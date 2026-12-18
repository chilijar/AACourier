# AACourier

安卓世界往 CarPlay 世界送信的信使（Android Auto → CarPlay courier）。

让 AA→CarPlay 转接盒获得 CarPlay 的**导航元数据通路**：设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance（RGI，0x5200–0x5204）消息，使车机 HUD / 仪表渲染转向指引——与真 iPhone 相同的效果，数据源却来自 Android 侧（Android Auto Trip、自有导航 App 或车机版高德的导航广播）。

命名约定：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= Courier；RGI 消息族昵称 = 信件（letter）。

## 当前状态

**Radxa Zero 3W 已跑通 Android Auto → CarPlay 的台架链路。** 守护进程在 Linux 上
以车机角色接收 Android Auto，并以手机角色把 H.264 画面、音频和导航信件送往 CarPlay。
画面原样转发，不做视频转码；支持从车机把触摸和按键送回手机。

| 验证项目 | 已验证的范围 |
|---|---|
| 无线 AA、冷启动与换机 | Zero 3W + Galaxy S22/S25：保留两台手机的配对，现有投影不会被另一台手机的普通蓝牙连接抢占；退出后可换机。断电启动后自动恢复无线 AA，也实测了手机晚到。 |
| 长时投影 | 修正 AV ACK 后，S25 双屏加媒体持续约 14 分钟；S22 双屏持续约 48 分钟。两轮都跨过旧版约 4097 帧的断点。 |
| 车机蓝牙引导 | 支持盒子主动连车机 `…caff`，也支持车机主动连盒子 `…cafe`。拨号方向不决定身份；由配件识别和 `0x5702` / `0x5703` 交换确认车侧角色，AirPlay 身份另由 HomeKit 验证。 |
| 共享 Wi-Fi | Moto 上的 DiPlay 通过蓝牙 iAP2 交付家庭 Wi-Fi 凭据，Zero 3W 未手动选网即可入网。S22 使用同一网络接入 AA，Moto 实际显示主屏；点开 AA 应用列表已验证线上 HID 报文和返向输入。 |
| 仪表、声音和 HUD | 同板实验室车机验证过双屏、媒体和导航音频、路线信件及中途接入。仪表需要车机支持第二路显示；HUD 车道数据尚未在手机侧取得。 |

共享 Wi-Fi 服务已安装到板上，下一次启动会使用它；**尚未从冷启动用该服务完整重跑**。
此前 DiPlay 的画面和触摸验收使用的是台架构建。真实车机、双无线并发、长时高负载、
整卡镜像和只读根部署仍待验收。

## 快速开始

**开发机**（不需要开发板）：

```bash
cargo test --workspace                       # 独立假手机和实验室车机回归，不需要模拟器
cargo run --bin aacourier                    # 默认通过 adb 连接已准备好的 Android 模拟器
cargo run --bin aacourier -- --car auto --car-iface wlan0 --car-forward
```

在 Linux 开发机准备 Rust 和 `protoc`；ARM64 交叉编译工具链、蓝牙配对和 AP/DHCP
配置见 [Zero 3W 部署指南](docs/zero-3w.md)。

**Zero 3W**：

- **独立网络**：用 [`scripts/cross-aarch64.sh`](scripts/cross-aarch64.sh) 构建；手机侧由盒子
  开 AP，车侧可用独立 Wi-Fi。完成一次配对后，由 systemd 启动并维护两侧连接。
- **DiPlay 共享网络台架**：用 [`scripts/build-diplay-aarch64.sh`](scripts/build-diplay-aarch64.sh)
  构建，按部署指南运行 [`deploy/install-shared.sh`](deploy/install-shared.sh)。车侧 iAP2
  交付凭据后才加入 Wi-Fi，端点来自 `0x4301` 或 mDNS；AA 使用 DHCP 地址和当前 AP 的
  BSSID。无需在配置里填写手机或车机的名字、MAC、IP 或端口。

## 文档索引

| 文档 | 内容 |
|---|---|
| [PLAN.md](PLAN.md) | 总体计划：结论、决策记录、阶段、风险登记 |
| [docs/rgi-protocol.md](docs/rgi-protocol.md) | RGI 协议契约：消息族、TLV、状态机、时序规则、车端容忍边界 |
| [docs/aa-to-rgi-mapping.md](docs/aa-to-rgi-mapping.md) | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| [docs/mock-car-design.md](docs/mock-car-design.md) | mock 车机（CarPlay 配件角色模拟器）设计 |
| [docs/verification.md](docs/verification.md) | 验证计划：测试金字塔、盒子三形态、CI |
| [docs/wireless-protocol.md](docs/wireless-protocol.md) | 无线协议、故障对照与台架实测 |
| [docs/hardware.md](docs/hardware.md) | 硬件要求 |
| [docs/zero-3w.md](docs/zero-3w.md) | Zero 3W 安装、共享 Wi-Fi、手机换机和只读根目录布局 |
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

模拟车机侧的按键：向 `--input-file` 指定的文件写一行，例如
`echo "key next" > tap`（下一曲）、`echo "key nav" > tap`（车机导航键）、
`echo "tap 322,75" > tap`（点击）。全部选项见 `aacourier --help`。

## 许可证

[GPL-3.0-or-later](LICENSE)。第三方代码来源与逐仓许可证核查见 [docs/references.md](docs/references.md)。
