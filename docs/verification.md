# 验证计划：测试金字塔与 mock 车规格

> 原则：协议与映射层验证完全不依赖真实车机硬件；实车只承担两件事（车端原生能力判据、终验）。

## 1. 测试金字塔

| 层 | 内容 | 载体 | 覆盖 |
|---|---|---|---|
| L0 | TLV 编码对拍 | 纯单测 | 字段/字节正确性、截断、枚举映射、发送行为落在车端已知容忍边界内 |
| L1 | 发送器 ↔ mock 车 | PC 两个进程 | 握手时序（0x5204 先于 0x5201）、订阅/停止、状态机全路径、容量窗口、无线承载 |
| L1.5 | **实车邮递员实验（手机直连）** | 无 root 开发手机 + 目标 BMW | 三级阶梯：1a 固定信件（验信封全链）/ 1b 假导航回放（验状态机与节奏）/ 1c amapilot 真数据旁路（验产品形态）。先于盒子集成，代码原样复用；车机无法验证消息真假，假数据必被照画 |
| L2 | 全链路软件闭环 | 一台/两台 PC | 模拟器 amapilot → AA 宿主 → 映射 → 发送器 → mock 车 HUD 窗口；端到端字段/节流 |
| L3 | 台架真车机（可选） | 拆车件 + 12V + 点火 CAN 模拟 | 真固件 parser 行为、渲染触发条件、OEM 容忍度 |
| L4 | 实车 | 目标车 | 判据复核 + 盒子终验 |

## 2. L0：对拍工程（2026-12-03 修订：代码基座换为公有领域来源）

- 解析器即测试器：采用 **carplayd 的 `carplay-metadata` crate**（公有领域：`tlv.rs` 为 iAP2 TLV 解析半边、`types.rs` 为 RouteGuidance/Maneuver 语义模型、`subscribe.rs` 为 0x5000/0x5200 订阅构造器）作为 conformance 参照实现，反向适配即得编码器。原计划的 mib2q `rgd_tlv.c` 移植改为**仅文档对照**（其代码为 GPL，避免引入开源义务）。
- Golden frame：mib2q 测试 fixture（语义级对拍，字节 fixture 仅作参考不复制代码）；carplayd docs/17 的设备实测记录（burst 行为、字段实测值）为行为基准。

## 3. L1：mock 车规格（PC/Linux）

基于开源车机角色实现改造（**定案：carplayd 为基座**，其已含 RGI 订阅/解析/元数据窗口；catplay rx / AllPlay 为备选，许可证状态见 references.md）。
**完整设计（协议栈分层、基座选型、RGI 桩 delta、陪跳项、MFi 处理、无线变体、TCP 实验室模式、
自举验证）见 `docs/mock-car-design.md`。** 要点：

1. **Identify 声明可配置**：sendmsgs/recvmsgs + 组件 0x001E 九个容量参数运行时可变，专测截断与窗口逻辑。
2. **0x5200/0x5203 脚本化触发**：会话建立后自动 Start；测试用例可指定时机与参数（sourceName、sourceSupportsRG、supportsExitInfo 组合）。
3. **双输出**：
   - 桌面 HUD 窗口（人看）：箭头字形 + 路名 + 距离条 + 车道条 + 状态灯；
   - 断言模式（机检，CI 用）：0x5204 先于引用它的 0x5201；状态机覆盖 LOADING/REROUTING/ARRIVED；机动索引窗口不越界；字符串不超声明容量；车道 ≤8。
4. **宽容度拨杆**：严格模式（比真车挑剔，提前暴露缺字段）/ 宽松模式（复刻 mib2q 记录的真车兜底行为）。
5. **无需 MFi**：被测对象是自家盒子栈，debug 构建放宽配件认证；真车 MFi 留实车阶段。
6. **双模式连接**：
   - 有线：PC 为 USB host，盒子/被测端为 device，直插（与真实车内角色一致）；
   - 无线：BlueZ BLE 广播 + hostapd 热点 + AirPlay 会话（PC 做配件角色）。附带价值：开发期持续验证"RGI 过无线承载"这一风险项。tx 侧无线胶水（BLE 配对状态机 + WiFi 接入）参照 catplay bluetooth crate 与 mib2q wireless 文档。

## 4. L2：盒子栈三形态（同一份代码）

| 形态 | 载体 | 对 mock 车连接 | 定位 |
|---|---|---|---|
| A 实机 | 生产盒子硬件 | USB device | 集成终验、性能、USB 实测（刷机构建，慢） |
| B 手机 | root 安卓机（full Android，与盒子同构） | 无线（BLE+WiFi） | 日常开发、路测演示（APK 热装，快） |
| C 进程 | Linux 桌面/服务器 | 回环或双机 USB gadget | 协议单测、CI 回归 |

**设计前提：传输层抽象。** CarPlay tx 栈把传输做成接口（USB gadget / TCP 回环 / BLE+WiFi），iAP2 与会话层不感知载体。catplay 的 crate 划分（usb / bluetooth / async / carplay）即按此边界。AA 宿主同理，桌面版与安卓版共享协议解析代码。

AA 源接入：真机 amapilot 走无线 AA（与生产一致）；模拟器跑 amapilot 经 adb forward/tcp 接盒子 AA 宿主（复用 DHU 时代 5277 端口代理技巧，顺带抓包）。

## 5. CI 管道（零设备依赖）

Trip 回放文件源：录制/合成 GAL 导航消息序列 → 回放 → AA 宿主解析 → 映射 → RGI 编码 → 喂 `rgd_tlv` 解析器 → 断言。全管道在 CI 跑，不依赖手机、盒子、mock 车任何运行体。

## 6. mock 车的第二用途：黑盒探测器（换栈前的侦察）

把现有黑盒（供应商栈）接到 PC mock 车上：

- 记录其 Identify 声明与控制行为 = 与实车兼容的"已知良好基线"，新栈照此对齐；
- 主动探测休眠能力：mock 车声明 RGI 组件 0x001E + recvmsgs，观察黑盒反应；`/info` 塞双显示器 + altScreen，看是否触发第二流（预期均无，验证"栈没实现"而非"固件阉割"）；
- 采集会话建立时长、视频帧率等性能基线，作为换栈后的回归对照。

## 7. 性能基线指标（换栈回归用）

- CarPlay 会话建立时长（插电/无线到出画面）
- 主屏视频帧率与端到端延迟（AA 手机→车机屏）
- 音频延迟
- RGI 通路：消息延迟与丢数（mock 车侧统计）
