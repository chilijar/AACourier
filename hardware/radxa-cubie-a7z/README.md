# Radxa Cubie A7Z 台架

Cubie A7Z 用于与 [Zero 3W](../radxa-zero-3w/README.md) 双机验证 AACourier。板载
Allwinner A733，CPU 为 2× Cortex-A76 + 6× Cortex-A55。AACourier 已部署并验证 S25 无线 AA、ChairPlay 双屏和媒体转发。

## 系统与管理连接

2026-12-25 的台架配置：

| 项目 | 状态 |
|---|---|
| 系统 | Radxa 官方 A733 Debian 13 Trixie KDE R9，microSD 版 `output_512` |
| 启动介质 | TF 卡 |
| 管理账号 | `radxa`，有 sudo 权限 |
| 有线网卡 | USB Realtek RTL8153，USB ID `0bda:8153`，接口 `enx00e04c2e6608` |
| 有线地址 | `192.168.137.3/24`，NetworkManager `Wired connection 1`，自动连接，不作为默认路由 |
| Windows 有线地址 | `192.168.137.1/24`，Windows 到板子 SSH 端口已验证可达 |
| 无线连接 | `wlan0` 连接台架热点，当前地址 `10.124.54.201`，由 DHCP 分配，可能变化 |

Windows 终端可用 `ssh radxa@192.168.137.3` 登录。开发机当前运行 WSL2 NAT，WSL
直接连接该有线地址曾超时，Windows 到板子的 SSH 端口可达；WSL 侧有线登录仍待打通。

官方镜像的 `/config/before.txt` 包含创建默认账号等首次启动指令。配置首次启动 Wi-Fi 时，
应保留原文件内容，在其中追加 `connect_wi-fi <SSID> <密码>`。该文件会在启动后删除。
本次曾因覆盖原文件导致账号未创建，后来通过 `/config/after.txt` 补建 `radxa` 和 sudo
权限。首次启动初始化的其余内容尚未逐项核对。

官方资料见 [Cubie A7Z 产品文档](https://docs.radxa.com/en/cubie/a7z)及
[系统镜像下载](https://docs.radxa.com/en/cubie/a7z/download)。

## 已知问题

### A733 BlueZ 可发现性兼容性（2026-12-25）

A733 控制器上 `btmgmt discov on 180` 返回 `Rejected`，在守护进程中还可能阻塞，导致共享
服务的配对 Agent 未注册。通过 `bluetoothctl discoverable on`（BlueZ Adapter1 D-Bus）可以
正常开启可发现性。通用修复已落在 `hardware/radxa-zero-3w/deploy/bluez_aa.py`，改为使用
Adapter1 D-Bus 属性并设置有限超时，Z3W 与 A733 共用该实现。A733 上手工前台运行已确认
`AA Wireless 已注册`，服务当前可维持 Discoverable 与 Pairable。

### A733 新设备与 ChairPlay 车机角色（2026-12-25）

共享模式自动登记逻辑与 Zero 3W 共用。未知设备在数字确认后按 BlueZ 车机服务特征、电脑类
或手机类属性暂定角色，配对成功后自动 trust 并持久化。设备类别只是首次分类线索，后续协议
握手确认角色。已登记车机即使不再公开 iAP2 UUID，也会进入主动 `ConnectProfile` 候选。

本轮 A733 现场状态：S25 与 PTEROSAUR 均已配对并 trusted，角色记录分别为 `aa_phone` 与
`carplay_headunit`。ChairPlay 仍显示首次设置页 `No iPhone paired`，自身配对目录为空；这
不同于 Windows 蓝牙设备列表的已连接状态。现场尚未确认新的 ChairPlay AirPlay 配对及车侧
iAP2／Wi-Fi 凭据交付，故不能据此宣称 A733 的 AA/CarPlay 全链路已通。Z3W 的既有配对和共享
模式部署不受此次硬件身份更换影响。

## ChairPlay 联调（2026-12-25）

A733 已使用 `target/diplay/aarch64-unknown-linux-gnu/release/aacourier` 建立 ChairPlay
会话。普通构建会在初始 SETUP 触发接收端 `NtpClock is already running`。
ChairPlay 使用 Standard 音乐模式，避免默认缓冲流 type 103 超出当前发送端枚举。
主屏声明 2732×794，手机发送 1920×558 H.264。AltScreen 已启用并收到仪表帧。
Windows 音频输出显式选择电脑扬声器，默认播放端点可能为板子的蓝牙音频。

板端服务用户 `aacourier` 需要 NetworkManager 的 `network-control`、
`settings.modify.system` 和 `wifi.scan` 权限。本机已安装仅针对该用户和这三项动作的
`/etc/polkit-1/rules.d/49-aacourier-network.rules`，否则收到车侧凭据后报
`org.freedesktop.NetworkManager.PermissionDenied`。原状态和程序备份在开发机 `~/tmp`。

显示重配恢复代码位于两板共用的 `radxa-zero-3w/deploy/bluez_aa.py`。确认原手机的
重配通知后，先等待自行接入并尝试 HFP 唤醒。仍未恢复时，仅对原手机执行一次蓝牙
断开重连。活跃 AA、主动退出、其他手机接入或会话标记变化时取消。

可发现性维护已改用有超时的 BlueZ D-Bus 设置，服务重启后确认完成 AA Wireless 注册。
显示重配恢复在 A733 上连续验证两次，最终主屏恢复 2732×794，两路视频及媒体计数持续增长。
