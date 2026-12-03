# mock 车（CarPlay 车机模拟器）设计

> 目标：在 PC/Linux 上完整扮演"车机"（配件角色），让被测对象（盒子的 tx 栈）以为自己在跟真车说话，
> 并把 RGI 链路验证到协议级。是 verification.md L1/L2 的核心设施，也是黑盒 recon 的探测器。

## 1. 角色与协议栈

真实世界里车机（配件）对 iPhone（发送方）做的事，mock 全要会：

```
┌─ mock 车（Linux PC）─────────────────────────────────────────┐
│ USB host（libusb）                                            │
│   └─ iAP2 链路层（成帧/会话/CRC）                              │
│        ├─ 识别：RequestIdentification ← 对端；                 │
│        │   Identify(IdentificationInformation) ← 我们发       │
│        │   ← RGI 声明的注入点（sendmsgs/recvmsgs + 组件 0x001E）│
│        ├─ 配件认证（MFi）：对端验我们，见 §5                    │
│        └─ 会话期消息收发：0x5200/0x5203 出，0x5201/02/04 入     │
│ NCM 网络面（cdc_ncm 驱动 + DHCP/静态 IP）                      │
│   └─ AirPlay 服务器（对端以"手机"身份来连）                     │
│        ├─ GET /info → 返回 plist（displays/features/设备信息）  │
│        ├─ control SETUP → 响应 enabledFeatures                 │
│        ├─ media SETUP → 给 type 110（将来 111）分配 dataPort    │
│        ├─ 流接收：128 字节头 + AES-CTR AVCC 访问单元            │
│        │   （可以只数帧不解密，但握手必须完整，见 §4）            │
│        ├─ 事件回发：触摸/HID/旋钮、昼夜、showUI、车辆状态        │
│        └─ 音频流端口（收 AAC；可选回发麦克风）                   │
│ RGI 桩（本项目新增的核心 delta）                                │
│   └─ 订阅状态机 + TLV 解析 + 语义模型 + 断言 + HUD 窗口          │
│ 输出：日志 / 桌面 HUD 窗口 / 断言报告 / trace 录制（golden 导出）│
└──────────────────────────────────────────────────────────────┘
```

关键分层事实：**RGI（0x5200-0x5204）走 iAP2 链路层，不走 AirPlay/NCM 网络**；视频/音频/输入事件走
AirPlay。但 RGI 只在主 CarPlay 会话建立后才有意义，所以 AirPlay 侧的舞必须陪跳完。

## 2. 基座选型（2026-12-03 许可证核查后定案）

| 候选 | 状态 | 结论 |
|---|---|---|
| `carplayd`（Pi 有线车机，公有领域） | **已含 RGI 接收**：`build_ident_info` 声明 0x5200/0x5201/0x5202 + param 30 routeGuidanceDisplayComponent；`carplay-metadata` crate（tlv.rs/types.rs/subscribe.rs）负责解析；GTK 元数据窗口展示当前道路/目的地/ETA/机动；视频/触摸/音频/麦克风全会话设备级验证（2026-07）；`legacy` 分支含无线工作，docs/19/21/22 为无线研究 | **定案：有线 mock 车基座**。原设计的 RGI 桩 delta 大幅缩小 |
| `catplay` 的 `catplay_carplay_rx_gadget` | 无 LICENSE（按开源决策可用） | 无线 mock 车形态的可选实现路径（BlueZ/hostapd 移植）；与产品 tx 同源同协议 crate |
| `AllPlay`（C++17 车机侧） | GPL-3.0 | 备选 |

剩余 delta（对 carplayd 的增量）：

1. **可配置 Identify 容量参数**（字符串上限/机动槽数/车道窗口，`build_ident_info` 参数化）
2. **断言模式**：0x5204 先于 0x5201、窗口不越界、字符串截断、状态机全路径（机检可挂 metadata_server 的 TCP :9004 快照流，或在 crate 层直接挂钩）
3. **HUD 窗口升级**：现有元数据窗口 → 箭头字形 + 距离条 + 车道条（现窗口已有 current road/destination/ETA/maneuver）
4. **0x5203/0x5204 覆盖**：carplayd 当前只收 0x5201/0x5202（车道未接入，见其 deferred 列表），按 mib2q 文档补 0x5204 车道与 0x5203 停止
5. 车型 profile 配置化（容量/时序/altScreen 探测声明）

## 3. RGI 桩 delta 清单（对基座的新增）

1. **Identify 注入**：识别响应里加 `sendmsgs=0x5200,0x5203`、`recvmsgs=0x5201,0x5202,0x5204`、
   组件 0x001E（九个容量参数：当前路名/目的地/后接路名/机动描述长度上限、机动槽数、车道描述长度、
   车道窗口），全部运行时可配置。格式参照 ftojke `iap2_ident.cfgfrag` 与 mib2q `rgd_tlv.h`。
2. **订阅状态机**：0x5200 的触发时机脚本化（会话建立后自动 / CarPlay 起来后 / 手动 / 用例指定），
   参数（componentId/sourceName/sourceSupportsRG/supportsExitInfo）可组合；0x5203 同理。
3. **解析器**：移植 mib2q `hook/routeguidance/rgd_tlv.c`（TLV 全表、54 机动枚举、车道模型），
   顺带成为 L0 对拍的同一份参照实现。
4. **语义模型 + 断言**（CI 模式）：
   - 0x5204 必须先于激活它的 0x5201；
   - 状态机全路径覆盖（LOADING/REROUTING/ARRIVED/结束）；
   - 机动索引窗口 ≤ 声明容量、索引单调不回收；
   - 字符串长度 ≤ 声明上限；车道 ≤ 8、每车道角度 ≤ 16；
   - 已发事件窗口模型一致性（索引前进不重发低于当前值）。
5. **宽容度拨杆**：严格模式（比真车挑剔）/ 宽松模式（复刻 mib2q 记录的真车兜底：
   距离 -1、junctionType 0、高亮角缺席均接受并记录）。
6. **桌面 HUD 窗口**（人看）：箭头字形（按机动类型查表画）+ 路名 + 距离条 + 车道条 + 状态灯，
   渲染语义与真车一致（车端自绘，无位图输入）。
7. **车型 profile 配置**：一组 YAML/JSON 声明（容量、时序、feature 集、`/info` displays 树），
   预置：minimal / Audi 类 / BMW 类 / altScreen 探测（双 displays + extendedFeatures，给黑盒
   recon 用）/ 严格模式。

## 4. 必须陪跳的部分（RGI 阶段不做但要走完）

- **FairPlay/加密握手**：流加密的握手响应必须正确完成，否则对端会话起不来。catplay_fairplay /
  AllPlay 均有实现可参照。
- **媒体流端口与反馈**：media SETUP 应答 dataPort；后续只消费字节、数帧、验证连续性（序号/节奏），
  不解密不解码。注意流协议的接收端反馈（pacing/队列信号）要回，否则发送方可能停发——参照
  mib2q 的 PACING/DECODER_QUEUE 文档。
- **音频端口**：同样只陪不译。
- **输入事件**：少量触摸/HID 事件回发，验证对端输入通路活着（换栈后主屏触控回归用）。
- **对等阶段升级**：换栈功能对等验证时（PLAN.md 红线项），视频升级为解码抽帧比对（连续性/帧率/花屏检测）、音频升级为解码回采（延迟/中断/通道行为），成为基线回归的执行载体。

## 5. MFi 认证处理（按对端分三种）

| 对端 | MFi 要求 | 处理 |
|---|---|---|
| 自家 tx 栈 debug 构建 | 可放宽 | 跳过/接受桩响应，协议其余部分全真 |
| 供应商黑盒（recon 用） | 会真验配件 | 两条路：MFi 签名 oracle（买一台便宜 Carlinkit 当签名器，carplayd 已验证此法）；或只观察认证前流量（Identify 及之前的消息） |
| 真 iPhone（mock 自身验证用） | 会真验 | 同上 oracle 路线 |

## 6. 无线变体

- PC 做配件角色：BlueZ BLE 广播（CarPlay 服务通告）+ hostapd 热点 + 同一套 AirPlay/iAP2 服务。
- tx 侧无线胶水（BLE 配对状态机 + WiFi 接入 + 会话隧道）参照 catplay bluetooth crate 与
  mib2q wireless 文档。
- 附加价值：开发期持续验证"RGI 过无线承载"风险项。

## 7. 实验室传输模式（CI 快通道）

mock 的 iAP2+AirPlay 栈前面加一个传输抽象：除 USB/BLE+WiFi 外暴露 TCP 模式。自家 tx 的 debug
构建也带 TCP 模式 → CI 里进程对进程自播全协议（不需要 USB、BLE、WiFi 任何真硬件）。
注意此模式只验证协议与逻辑，不验证链路层（USB gadget、射频），后者由形态 A/B 补。

## 8. mock 自身的验证（自举，先于测它人）

1. **MFi oracle + 真机对端**：真 iPhone（或黑盒）连 mock，基础 CarPlay 会话（识别→认证→
   /info→SETUP→出流）走通，证明 mock 的配件角色是"真车级"的；
2. 黑盒 recon 场景顺手完成（mock 当间谍：记录黑盒 Identify 基线、探测 RGI/altScreen 休眠能力）；
3. 之后才接入被测 tx 栈。

## 9. 交付物与工作量构成

交付：单进程 mock-car + 车型 profile 集 + HUD 窗口 + 断言/trace 输出 + （可选）TCP 模式。

构成（不含基座自身修 bug）：
- 基座移植到 PC（carplayd 基本现成；catplay rx 需换 BlueZ/hostapd）
- RGI 桩（解析器移植 + 订阅状态机 + 断言集）——主体
- Identify/profile 配置化
- HUD 窗口渲染
- FairPlay 握手对齐（若基座已含则免）

## 10. 与既有文档的关系

- 验证层级定义见 verification.md（本文档是其 §3 的展开）
- RGI 协议细节见 rgi-protocol.md（容量/时序/容忍边界的 normative 来源）
- 黑盒探测场景见 box-recon.md §三
