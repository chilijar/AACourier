# AACourier

AACourier 是运行在 Linux 开发板上的 **Android Auto → CarPlay 转接盒**。它接收 Android
手机的无线投影，把画面、声音和导航指引送到 CarPlay 车机，并把车机触摸和按键回传给手机。
导航指引通过 iAP2 Route Guidance（RGI）发送，供支持该功能的车机在仪表或 HUD 显示。

## 当前状态

**Radxa Zero 3W 已跑通台架链路。** H.264 画面原样转发，无需视频转码。

| 验证项目 | 已验证的范围 |
|---|---|
| 无线 AA、冷启动与换机 | Zero 3W + Galaxy S22/S25：保留两台手机的配对，现有投影不会被另一台手机的普通蓝牙连接抢占；退出后可换机。断电启动后自动恢复无线 AA，也实测了手机晚到。 |
| 长时投影 | S25 双屏加媒体持续约 14 分钟；S22 双屏持续约 48 分钟，两轮均无中途重连。 |
| 车机蓝牙引导 | 支持盒子主动连车机 `…caff`，也支持车机主动连盒子 `…cafe`。拨号方向不决定身份；由配件识别和 `0x5702` / `0x5703` 交换确认车侧角色，AirPlay 身份另由 HomeKit 验证。 |
| 共享 Wi-Fi | Moto 上的 DiPlay 通过蓝牙 iAP2 交付家庭 Wi-Fi 凭据，Zero 3W 未手动选网即可入网。S22 使用同一网络接入 AA，Moto 实际显示主屏；点开 AA 应用列表已验证线上 HID 报文和返向输入。 |
| 仪表、声音和 HUD | 同板实验室车机验证过双屏、媒体和导航音频、路线信件及中途接入。仪表需要车机支持第二路显示；HUD 车道数据尚未在手机侧取得。 |

**待验收：**共享 Wi-Fi 服务的完整冷启动、真实车机、双无线并发、长时高负载、整卡镜像和只读根部署。

## 台架硬件

| 设备 | 实验用途 |
|---|---|
| **Radxa Zero 3W（RK3566、1 GB RAM、无 eMMC）** | 从 microSD 启动，运行 Radxa 官方 Debian Bookworm b1；板载 AIC8800D80 提供蓝牙与 Wi-Fi。 |
| **Samsung Galaxy S22 / S25** | Android Auto 真机，分别验证无线建链、长时投影和双机换机。 |
| **Motorola Moto X40（XT2301-5）** | 运行 DiPlay，作为无线 CarPlay 车机模拟器，接收主屏画面并回传触摸。 |
| **家庭双频 Wi-Fi 路由器** | 共享网络台架使用其 5 GHz Wi-Fi，Zero 3W 由车侧 iAP2 凭据引导入网。 |
| **RTL8153 USB 千兆以太网适配器** | 接 Zero 3W 的 USB-C 2（Host），提供独立有线 SSH；USB-C 1 给板子供电。 |

第二块 USB Wi-Fi 网卡及 USB Hub 属于双无线方案的备选硬件，尚未纳入上述实测台架。

## 快速开始

**Zero 3W**：

- **独立网络**：用 [`scripts/cross-aarch64.sh`](scripts/cross-aarch64.sh) 构建；手机侧由盒子
  开 AP，车侧可用独立 Wi-Fi。完成一次配对后，由 systemd 启动并维护两侧连接。
- **DiPlay 共享网络台架**：用 [`scripts/build-diplay-aarch64.sh`](scripts/build-diplay-aarch64.sh)
  构建，按部署指南运行 [`deploy/install-shared.sh`](deploy/install-shared.sh)。车侧 iAP2
  交付凭据后才加入 Wi-Fi，端点来自 `0x4301` 或 mDNS；AA 使用 DHCP 地址和当前 AP 的
  BSSID。无需在配置里填写手机或车机的名字、MAC、IP 或端口。

**开发验证**：准备 Rust 和 `protoc` 后运行 `cargo test --workspace`。全仓测试不需要模拟器；
可使用实验室车机和独立假手机验证协议。

## 文档索引

| 文档 | 内容 |
|---|---|
| [PLAN.md](PLAN.md) | 总体计划：结论、决策记录、阶段、风险登记 |
| [docs/rgi-protocol.md](docs/rgi-protocol.md) | RGI 协议契约：消息族、TLV、状态机、时序规则、车端容忍边界 |
| [docs/aa-to-rgi-mapping.md](docs/aa-to-rgi-mapping.md) | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| [docs/mock-car-design.md](docs/mock-car-design.md) | mock 车机（CarPlay 配件角色模拟器）设计 |
| [docs/verification.md](docs/verification.md) | 测试与验证方法 |
| [docs/wireless-protocol.md](docs/wireless-protocol.md) | 无线协议、故障对照与台架实测 |
| [docs/hardware.md](docs/hardware.md) | 硬件要求 |
| [docs/zero-3w.md](docs/zero-3w.md) | Zero 3W 安装、共享 Wi-Fi、手机换机和只读根目录布局 |
| [docs/box-recon.md](docs/box-recon.md) | 既有转接盒的侦察清单 |
| [docs/references.md](docs/references.md) | 参考仓库、证据日志、许可证与来源核查 |
| [docs/real-car.md](docs/real-car.md) | 实车实验操作指南 |

## 技术路线

单一 Rust 工作区，三源合成：

- [catplay](https://github.com/catplay-labs/catplay) crates：CarPlay 协议基座（iAP2 / AirPlay / FairPlay / USB / 蓝牙），无线手机角色与视频/音频流
- [carplayd](https://github.com/lvalen91/carplayd) 的 `carplay-metadata` crate：RGI TLV 类型与订阅（公有领域，反向适配为发送端）
- 自研：AA 宿主（协议件 + 无感建链）、AA Trip → RGI 映射层、守护进程

| 代码 | 职责 |
|---|---|
| `crates/aacourier` | 守护进程、双端会话、媒体与输入转发 |
| `crates/aahost` | Android Auto 宿主、无线引导与导航数据接收 |
| `crates/airplay`、`crates/iap2` | CarPlay 会话、车侧蓝牙引导、iAP2 控制隧道 |
| `crates/rgi` | 导航信件编码与 AA Trip 映射 |
| `deploy/` | Zero 3W 的蓝牙、网络协调和 systemd 服务 |

## 许可证

[GPL-3.0-or-later](LICENSE)。第三方代码来源与逐仓许可证核查见 [docs/references.md](docs/references.md)。
