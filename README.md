# AACourier

安卓世界往 CarPlay 世界送信的信使（Android Auto → CarPlay courier）。

让 AA→CarPlay 转接盒获得 CarPlay 的**导航元数据通路**：设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance（RGI，0x5200–0x5204）消息，使车机 HUD / 仪表渲染转向指引——与真 iPhone 相同的效果，数据源却来自 Android 侧（Android Auto Trip、自有导航 App 或车机版高德的导航广播）。

命名约定：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= Courier；RGI 消息族昵称 = 信件（letter）。

## 当前状态

**pi 类 Linux 开发板形态，第一步已完成（2026-12-13）：Android Auto 的无感建链 + 接收能力。**

`cargo run --bin aacourier` 起一个常驻守护进程。无参数即连模拟器，自动完成：
拉起手机上的 AA head unit server、端口转发、首次连接的授权、断线重连，以及
手机一端 AA 进程卡死时的恢复。它接收四路数据——视频、媒体音乐、导航播报、
导航行程（转成 RGI 信件）——并把车机侧的按键（媒体 / 导航硬按钮、播放暂停、
上一曲下一曲、音量、语音搜索等）送到手机。

以上都在模拟器（Android 14 + AA 17.8）的真实链路上验证过。另有 250 项不依赖
模拟器的测试，其中含一个独立实现的"假手机"，覆盖握手、分片重组、断线重连、
连接槽卡死恢复等路径。

**第二步的第一段也已完成（2026-12-13）：CarPlay 连线。** 加上
`--car <车机 ip:port>`（或 `--car auto` 用 mDNS 发现车机）后，守护进程会以
手机角色连上车机：建立 AirPlay 会话，并完成 iAP2 控制隧道的握手（识别与
认证——车机在会话建立后会立刻发起握手并一直等待应答）。配对记录可用
`--car-pairing` 落盘（之后重连不必重新配对），断线后自动重连。只加 `--car`
时它只负责连接，不向车机发送任何内容。

**转发也已接入（2026-12-13）：** 再加 `--car-forward`，守护进程会把收到的
主屏画面、声音和导航信件经车机会话送出去，并把车机的按键和触摸回传给手机。
车机比手机晚连上时，守护进程会请手机补发关键帧，车机上照样有画面。这部分
已在实验室车机上验证，真实车机尚未验证。

**三条通道的确认结果**（模拟器实测，即 Android Auto 能否把数据送到本机）：

| 通道 | 结果 |
|---|---|
| 中控屏 | 能。手机送来 800x480 的 H.264 画面 |
| 仪表 | 能。连上的车机有仪表显示屏时，守护进程自动向手机声明仪表显示屏（分辨率按车机的尺寸挑最接近的一档），导航 App 单独推一路画面，经 `--car-forward` 送到车机的仪表屏；没有车机时加 `--cluster-display` 手动声明 |
| HUD | 部分。转向类型、路名、提示文字、距离、时间都能收到；车道信息不在线上数据里，HUD 上的车道箭头暂时做不了 |

尚未完成：
- pi 板上让手机连进来的真实方式（蓝牙 + WiFi，或 USB）——模拟器无法验证；
- 在真实的 aarch64 板子上运行（交叉编译和本机模拟运行已通过，见
  `scripts/cross-aarch64.sh`）；
- 仪表显示屏的画面送到 CarPlay（需要车机支持第二路屏幕）；
- HUD 的车道指引（手机发来的数据里没有车道，原因未查清）；
- `--car auto` 的 mDNS 发现在真实网络上的验证。

此前的实验室闭环（固定信件、假导航回放、真数据上"车"）保留，见 PLAN.md
与 docs/wireless-protocol.md §7–§8。

## 文档索引

| 文档 | 内容 |
|---|---|
| [PLAN.md](PLAN.md) | 总体计划：结论、决策记录、阶段、风险登记 |
| [docs/rgi-protocol.md](docs/rgi-protocol.md) | RGI 协议契约：消息族、TLV、状态机、时序规则、车端容忍边界 |
| [docs/aa-to-rgi-mapping.md](docs/aa-to-rgi-mapping.md) | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| [docs/mock-car-design.md](docs/mock-car-design.md) | mock 车机（CarPlay 配件角色模拟器）设计 |
| [docs/verification.md](docs/verification.md) | 验证计划：测试金字塔、盒子三形态、CI |
| [docs/hardware.md](docs/hardware.md) | 硬件要求 |
| [docs/zero-3w.md](docs/zero-3w.md) | Zero 3W 安装、systemd 服务与只读根目录布局 |
| [docs/box-recon.md](docs/box-recon.md) | 既有转接盒的侦察清单 |
| [docs/references.md](docs/references.md) | 参考仓库、证据日志、许可证与来源核查 |
| [docs/real-car.md](docs/real-car.md) | 真车实验 runbook（1c 实车交付形态：流程/判据/风险） |

## 技术路线

单一 Rust 工作区，三源合成：

- [catplay](https://github.com/catplay-labs/catplay) crates：CarPlay 协议基座（iAP2 / AirPlay / FairPlay / USB / 蓝牙），无线手机角色与视频/音频流
- [carplayd](https://github.com/lvalen91/carplayd) 的 `carplay-metadata` crate：RGI TLV 类型与订阅（公有领域，反向适配为发送端）
- 自研：AA 宿主（协议件 + 无感建链）、AA Trip → RGI 映射层、守护进程

部署形态：**pi 类 Linux 开发板上的原生守护进程**（2026-12-13 起）。同手机
APK 形态已移除——AA 18.1+ 的 head unit server uid 过滤使该形态不可行
（docs/wireless-protocol.md §8.14），工程目标亦已转向 pi 板。

```
crates/
├── rgi/       # RGI 信件编码：语义模型、TLV 构造（NUL 终止字符串）、固定信件、
│              #   假导航回放脚本（fake_route：距离倒数 + 转弯 + 到达）
├── iap2/      # 信封：链路层（SOP 成帧/校验/seq-ack/SYN，真机抓包向量对齐）
│              #   + CourierSession 状态机（流式收包/DETECT 容忍/0x5200-0x5203）
├── aahost/    # AA 宿主协议件（"车机"角色）：
│              #   session.rs（握手、通道、四路出口、主动保活）、
│              #   link.rs（无感建链：自动拉起 / 首连授权 / 重连 / 卡死恢复）、
│              #   input.rs（车机按键 → 手机：HID 翻译表 + ch3 编码）、
│              #   video / audio / nav pipeline（ch2 / ch4+ch5 / ch6 → 事件）、
│              #   tests/（假手机：AA 手机侧的独立实现）
├── aacourier/ # 守护进程（pi 板部署形态）：无感建链 + 接收出口 + 车机按键注入
│              #   + carlink（CarPlay 连线：定位车机 / 配对记录 / 保持 / 重连）
├── airplay/   # CarPlay 手机角色（catplay 基座）：client + labcar（实验室车机）
│              #   + tunnel（AirPlay 会话内的 iAP2 控制隧道，RGI 的无线承载）
├── testcar/   # 假车机：TCP 车机角色驱动（握手→订阅→信件逐项语义校验→停订）
├── refcar/    # 参照车机：carplayd（公有领域）对拍，接受我们的完整协议栈
└── courier/   # Courier 客户端：TCP 实验室模式 demo（固定信件）
```

```bash
cargo run --bin aacourier      # 守护进程：连模拟器，自动拉起 AA 并保持连接
cargo run --bin aacourier -- --car 192.168.0.10:7000   # 同时连车机（只连接）
cargo test --workspace         # 238 项测试，不依赖模拟器
```

模拟车机侧的按键：向 `--input-file` 指定的文件写一行，例如
`echo "key next" > tap`（下一曲）、`echo "key nav" > tap`（车机导航键）、
`echo "tap 322,75" > tap`（点击）。全部选项见 `aacourier --help`。

## 许可证

[GPL-3.0](LICENSE)（整仓）。第三方代码来源与逐仓许可证核查见 [docs/references.md](docs/references.md)。
