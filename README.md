# AACourier

安卓世界往 CarPlay 世界送信的信使（Android Auto → CarPlay courier）。

让 AA→CarPlay 转接盒（或任意 Android 设备）获得 CarPlay 的**导航元数据通路**：设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance（RGI，0x5200–0x5204）消息，使车机 HUD / 仪表渲染转向指引——与真 iPhone 相同的效果，数据源却来自 Android 侧（Android Auto Trip、自有导航 App 或车机版高德的导航广播）。

命名约定：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= Courier；RGI 消息族昵称 = 信件（letter）。

## 当前状态

研究/设计阶段（docs-first）已完成；发送器原型期进行中（实车"邮递员实验"三级阶梯：固定信件 → 假导航回放 → 真实导航数据）。**无线工程主体（W3+W4）实验室闭环**：iAP2 全栈与 AirPlay 会话段以 catplay 为基座跑通完整发送方引导（TCP → SETUP → /info → 事件通道；预配对 `/pair-verify` + ChaCha 加密会话）；**RGI 信件已走通 AirPlay 会话内的 iAP2 控制隧道**（识别 → 认证 → 订阅 → 信件 → 车侧语义校验 → 停订，`crates/airplay/src/tunnel.rs`）。下一步：1b 假导航回放过隧道、W1 经典蓝牙、W2 WiFi 入网，之后上真车。

## 文档索引

| 文档 | 内容 |
|---|---|
| [PLAN.md](PLAN.md) | 总体计划：结论、决策记录、阶段、风险登记 |
| [docs/rgi-protocol.md](docs/rgi-protocol.md) | RGI 协议契约：消息族、TLV、状态机、时序规则、车端容忍边界 |
| [docs/aa-to-rgi-mapping.md](docs/aa-to-rgi-mapping.md) | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| [docs/mock-car-design.md](docs/mock-car-design.md) | mock 车机（CarPlay 配件角色模拟器）设计 |
| [docs/verification.md](docs/verification.md) | 验证计划：测试金字塔、盒子三形态、CI |
| [docs/hardware.md](docs/hardware.md) | 硬件要求 |
| [docs/box-recon.md](docs/box-recon.md) | 既有转接盒的侦察清单 |
| [docs/references.md](docs/references.md) | 参考仓库、证据日志、许可证与来源核查 |

## 技术路线

单一 Rust 工作区，三源合成：

- [catplay](https://github.com/catplay-labs/catplay) crates：CarPlay 协议基座（iAP2 / AirPlay / FairPlay / USB / 蓝牙），无线手机角色与视频/音频流
- [carplayd](https://github.com/lvalen91/carplayd) 的 `carplay-metadata` crate：RGI TLV 类型与订阅（公有领域，反向适配为发送端）
- 自研：AA 宿主（本机 5277 客户端）+ AA Trip → RGI 映射层

经 cargo-ndk 编译为 aarch64 Android 原生服务。当前形态：**手机 App 优先**（无 root 纯 APK，AA 生态完整上车），盒子为后续部署形态（同一代码库）。

```
crates/
├── rgi/      # RGI 信件编码：语义模型、TLV 构造、固定信件
├── iap2/     # 信封：链路层（SOP 成帧/校验/seq-ack/SYN，真机抓包向量对齐）
│             #   + CourierSession 状态机（流式收包/DETECT 容忍/0x5200-0x5203）
├── testcar/  # 假车机：TCP 车机角色驱动（握手→订阅→信件逐项语义校验→停订）
├── refcar/   # 参照车机：carplayd（公有领域）对拍，接受我们的完整协议栈
├── airplay/  # W3/W4 集成层：AirPlay 手机角色（catplay 基座）——client（发送方会话）
│             #   + labcar（实验室车机，阶段可观测）+ tunnel（AirPlay 会话内的
│             #   iAP2 控制隧道：识别/认证/订阅/信件投递，RGI 的无线承载）
│             #   + 双进程 demo
└── courier/  # Courier 客户端：TCP 实验室模式 demo（固定信件），后续生长为无线 iPhone 角色
```

双进程 wire 级闭环 ×2：iAP2 层（`cargo run --bin testcar` +
`cargo run --bin courier-demo`）与 AirPlay 层（`cargo run --bin labcar-demo` +
`cargo run --bin courier-air-demo <addr>`，含 RGI 信件隧道全链）。138 项
单测/集成测试全绿，含字节滴灌（分片 TCP）容错、配对加密会话路径与
AirPlay 隧道信件语义校验。

## 许可证

[GPL-3.0](LICENSE)（整仓）。第三方代码来源与逐仓许可证核查见 [docs/references.md](docs/references.md)。
