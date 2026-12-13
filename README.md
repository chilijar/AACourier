# AACourier

安卓世界往 CarPlay 世界送信的信使（Android Auto → CarPlay courier）。

让 AA→CarPlay 转接盒获得 CarPlay 的**导航元数据通路**：设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance（RGI，0x5200–0x5204）消息，使车机 HUD / 仪表渲染转向指引——与真 iPhone 相同的效果，数据源却来自 Android 侧（Android Auto Trip、自有导航 App 或车机版高德的导航广播）。

命名约定：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= Courier；RGI 消息族昵称 = 信件（letter）。

## 当前状态

研究/设计阶段（docs-first）已完成。**Phase 1a + 1b 已在 AirPlay 无线形态实验室闭环**：iAP2 全栈 + AirPlay 会话段（catplay 基座）跑通完整发送方引导（TCP → SETUP → /info → 事件通道；`/pair-verify` + ChaCha 加密会话）；**RGI 信件已走通 AirPlay 会话内的 iAP2 控制隧道**——固定信件（1a）与假导航回放（1b：距离倒数 + 两次转弯 + 到达的 13 步脚本，序列级状态机校验）均通过（`crates/airplay/src/tunnel.rs`）。下一步：1c 真数据（本机 aa-host 连 5277 收 amapilot Trip）或 W1/W2 无线前半段，之后上真车。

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
| [docs/real-car.md](docs/real-car.md) | 真车实验 runbook（1c 实车交付形态：流程/判据/风险） |

## 技术路线

单一 Rust 工作区，三源合成：

- [catplay](https://github.com/catplay-labs/catplay) crates：CarPlay 协议基座（iAP2 / AirPlay / FairPlay / USB / 蓝牙），无线手机角色与视频/音频流
- [carplayd](https://github.com/lvalen91/carplayd) 的 `carplay-metadata` crate：RGI TLV 类型与订阅（公有领域，反向适配为发送端）
- 自研：AA 宿主（本机 5277 客户端）+ AA Trip → RGI 映射层

部署形态：**pi 类 Linux 开发板上的原生守护进程**（2026-12-13 起）。同手机
APK 形态已移除——AA 18.1+ 的 head unit server uid 过滤使该形态不可行
（docs/wireless-protocol.md §8.14），工程目标亦已转向 pi 板。

```
crates/
├── rgi/      # RGI 信件编码：语义模型、TLV 构造（NUL 终止字符串）、固定信件、
│             #   假导航回放脚本（fake_route：距离倒数 + 转弯 + 到达）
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
`cargo run --bin courier-demo`）与 AirPlay 层（`cargo run --bin labcar-demo [seq]` +
`cargo run --bin courier-air-demo <addr> [replay]`——固定信件或 1b 假导航回放）。
144 项单测/集成测试全绿，含字节滴灌（分片 TCP）容错、配对加密会话路径、
AirPlay 隧道信件语义校验与序列级状态机校验。

## 许可证

[GPL-3.0](LICENSE)（整仓）。第三方代码来源与逐仓许可证核查见 [docs/references.md](docs/references.md)。
