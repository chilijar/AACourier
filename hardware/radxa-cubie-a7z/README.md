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

## A733 硬件视频转发（2026-12-25）

A733 镜像预装 CedarC 2.0、`libVE` 与 Allwinner OpenMAX。实测 GStreamer 元件
`omxhevcvideodec` 与 `omxh264videoenc` 可用。当前 A733 专用管线为：

```text
S25 3840×2160 HEVC → CedarC 硬解 → 裁剪为 2732×794 → NV12 → CedarC H.264 High 硬编 → CarPlay 主屏
```

AA 仪表画面保持原生 H.264 转发到 CarPlay AltScreen。Zero 3W 继续使用 MPP 硬解
和 x264 软编，两种路径在构建阶段选取独立的 `native-avc.rs`。

### 硬件与画布验证

- `/etc/cedarc.conf` 默认 `enable_scaledown_while_4k = 1`，完整 4K 输入会被 CedarC
  降采样。A733 服务经独立配置 `/etc/aacourier/cedarc-a733.conf` 关闭此项，并通过
  systemd `BindReadOnlyPaths` 只读挂载，不改系统配置原文件。
- CedarC 硬解输出 YV12。3840×2160 输入的分配尺寸为 3840×2176，末尾包含 16 行对齐填充。
  裁剪参数为 `top=682 bottom=700 left=554 right=554`，得到 2732×794。
- GStreamer 原生编码器默认输出 H.264 High Profile。AA/ChairPlay 实测协商 H.264，
  ChairPlay 主屏由 D3D11VA 解码。仪表屏为独立通道，继续用手机 H.264 源。
- CedarC 在 `aacourier` 普通服务账号下初始化会于 `VeRelease(NULL)` 崩溃，即使开放
  CedarC 与 dma-buf 设备节点仍失败。A733 实验 drop-in 临时将服务切为 root。该限制
  目前未解决。服务覆盖在 `deploy/a733-hardware.conf`。

### 实时台架结果

首次接入确认 S25 发来 3840×2160 HEVC，主屏硬编已经产出参数集与 H.264 首帧，ChairPlay
成功渲染。首轮随后误触发 `decoder backlog`，原因是首帧输出时启动积压尚有 37 帧，
代码却把上限从 64 过早切回 32。A733 专用路径现使用固定 64 帧有界待处理窗口。

修复后的实时接入持续运行超过 90 秒，AACourier 处理超过 700 帧，内部统计为
`drop=0`、`skipped=0`，pending 常态 1–5 帧，峰值低于 6。主屏、1280×720 仪表屏与媒体
均持续转发。ChairPlay 两路屏幕均报告首帧渲染，主屏使用 D3D11VA，接收日志无 RTP
序号缺口，音频包持续到达。该验证适用于当前 S25、A733、ChairPlay 台架组合。

### Profile 与收尾观察

- `vencoderdemo` 对 2732×794 做 300 帧 H.264 High 硬编约 3 秒，FFmpeg 严格解码完整
  300 帧且无错误。
- 同一输入分别要求 Main 与 High 时，两份输出的 30 帧 VCL NAL 字节完全相同，仅
  SPS/PPS 不同。Main SPS/PPS 替换为 High 头后严格解码通过，说明当前 CedarC 参数
  组合下 Main 头和实际编码工具不一致。Baseline 还出现 CABAC/CAVLC 不匹配，暂未使用。
  已验证 ChairPlay 对 High Profile 的接受和解码不报错。
- 2732×794 NV12 按 30 fps 节奏输入 GStreamer 编码器 600 帧，FFmpeg 严格解码 599 帧，
  没有损坏帧。5 帧最小日志显示送入 5 帧后输出 4 帧即报告 `Drained`，推测是 EOS 收尾
  未排尽末帧。实时 90 秒转发中未见对应持续丢帧，收尾少帧不影响运行中的持续输入。
- GStreamer HEVC 解码器和 H.264 编码器放在同一管线时，默认 buffer pool 协商曾导致
  `videoconvert` 报错并触发 OpenMAX 编码器释放竞态。硬编前加入
  `identity drop-allocation=true` 后，同进程全硬件管线通过，120 帧离线输入约 3.36 秒，
  输出严格解码无错误。

测试命令、合成流与完整日志位于开发机 `~/tmp/a733-venc-investigation/`。

## A733 专用实验部署

构建使用 `scripts/build-hardware-aarch64.sh`，底层构建选项为
`--a733-native-avc`。仅该选项复制 A7Z 自己的 `scripts/native-avc.rs`，Zero 3W
原 `native-avc.rs` 保持不变。运行时还须机型匹配 `radxa,cubie-a7z` 或
`allwinner,sun60i-a733`，并设置 `AAC_A733_HW_TRANSCODE=1` 才启用。

`deploy/a733-hardware.conf` 是实验服务覆盖，因 CedarC 普通账号初始化问题，
当前将服务用户设为 root。专用 `/etc/aacourier/cedarc-a733.conf` 仅关闭 4K
降采样，经 `BindReadOnlyPaths` 提供给服务，不改系统 `/etc/cedarc.conf`。
主屏限定 2732×794，4K HEVC 输入经硬解、裁剪和硬编输出 H.264 High Profile，
仪表屏维持原转发方式。尚待实际车机确认 High Profile 兼容性。

实验版已部署至 A733 并完成 AA、ChairPlay 实时双屏与音频验收。CedarC 普通服务账号
初始化仍会在 `VeRelease(NULL)` 崩溃，故部署覆盖将 systemd 服务切为 root。原程序及
配置备份在开发机 `~/tmp/a733-hw-deploy-backup/`。恢复时用其中 `program` 替换
`/usr/local/bin/aacourier`，移除
`/etc/systemd/system/aacourier-shared.service.d/a733-hardware.conf`，执行
`systemctl daemon-reload` 并重启 `aacourier-shared`，服务用户即恢复为 aacourier。

修复后的实时测量记录：手机声明 3840×2160 HEVC；主屏每秒约 28–30 个编码输入，
编码完成帧和关键帧持续增加。超过 700 帧时仍为 `drop=0`、`skipped=0`，待处理数
主要为 1–5 帧，峰值低于 6。热态采样的硬解 p50 约 60–120 ms，裁剪约 9–16 ms，
硬编约 28–34 ms；冷启动首帧解码约 1.3 秒。仪表和媒体并行期间，两路转发持续。
ChairPlay 主屏 D3D11VA、仪表屏软件解码均报告首帧，连续统计无 RTP 序号缺口。
该结果为当前台架负载下约 90 秒的实测，不代表其他车机、长时热稳态或所有手机都无丢帧。
