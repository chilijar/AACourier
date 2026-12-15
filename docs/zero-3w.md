# Radxa Zero 3W 部署

面向带 systemd 的 arm64 Debian（glibc ≥ 2.30）。当前服务运行投影 TCP 监听和
CarPlay 转发；手机侧热点、车机侧 Wi-Fi 和手机的蓝牙引导由外部准备。两块网卡
的角色可以对调；`AA_LINK` 填手机侧地址，`--car-iface` 填车机侧接口。

## 1 GB Zero 3W + RTL8812BU

这套组合可作为无桌面转接盒的首选台架配置。AACourier 直接转发 H.264；开发机
的高码率双屏回环压测在约 63 Mbit/s 下所有视频帧均到达，守护进程峰值内存约
18 MiB（见 [压测记录](wireless-protocol.md#821-高码率双屏转发压测2026-12-13)）。
板上 CPU、无线吞吐和温度仍需实测。

- 优先使用 [Armbian Debian Minimal（current，6.18 系列）](https://armbian.com/boards/radxa-zero3)。
  RTL8812BU 走主线 `rtw88_8822bu`，需要 `rtw88/rtw8822b_fw.bin`（Debian 的
  `firmware-realtek`）。用 `lsusb` 的 VID:PID 对照
  [内核驱动](https://github.com/torvalds/linux/blob/v6.18/drivers/net/wireless/realtek/rtw88/rtw8822bu.c)
  或 `modinfo rtw88_8822bu` 的别名，按实物确认绑定；不要仅凭商品名判断。
- 首测用 RTL8812BU 开手机侧 5 GHz WPA2 热点，板载 Wi-Fi 连车机，板载经典蓝牙
  做 AA 引导。优先选择当地允许的非 DFS 信道，并用 `iw phy` 确认 AP 能力与信道
  限制。按 [Radxa FAQ](https://docs.radxa.com/en/zero/zero3/faq)，早期 AP6212
  板载 Wi-Fi 只有 2.4 GHz；如果双链路都要求 5 GHz，需要双频板修订或再加一块双频
  网卡。新版也要验证镜像能同时拉起板载 Wi-Fi 和蓝牙。
- USB 网卡插 USB-C 2（Host），USB-C 1 给板子供电。Radxa
  [产品简报](https://dl.radxa.com/zero3/compliance/3w/TELEC/User%20Manual.pdf)
  给出的 Host 口上限为 500 mA；网卡峰值超过预算或负载下出现 USB 复位时，用
  独立供电的 USB Hub 验证。上车前先跑双链路加双屏，观察丢帧、温度和 USB 重连。

### USB 网卡型号（小型车载安装）

- **USB-C 直插候选：RTL8821CU**。Wi-Fi 5 单流，5 GHz 标称链路速率最高 433 Mbit/s；
  [Linux 6.18 的 `rtw88_8821cu` 驱动表](https://github.com/torvalds/linux/blob/v6.18/drivers/net/wireless/realtek/rtw88/rtw8821cu.c)
  列有 `0bda:c811`、`0bda:c820`、`0bda:c82b` 等。型号未确认前先让卖家提供
  VID:PID；优先只提供 Wi-Fi、插上直接枚举为网卡的版本。实际验收手机侧 5 GHz WPA2 AP、
  双无线吞吐和冷启动识别，并确认插头外壳不挡 USB-C 1 的电源线。
- **USB-A 小型首选 TP-Link Archer T3U Nano V1**：[约 19.9 × 15.7 × 7.4 mm](https://static.tp-link.com/2020/202012/20201228/Archer%20T3U%20Nano(EU&US)1.0_Datasheet.pdf)，
  USB-A / USB 2.0。到货核对 USB ID `2357:012e`，在 [Linux 6.18 的 `rtw88_8822bu` 驱动表](https://github.com/torvalds/linux/blob/v6.18/drivers/net/wireless/realtek/rtw88/rtw8822bu.c)
  里。`rtw88_8822bu` 是驱动名，同一驱动也支持这个 Nano 型号。
- **次选 Archer T3U V1**（非 Plus、非 Nano）：[约 40.5 × 19.7 × 10.3 mm](https://www.tp-link.com/us/home-networking/usb-adapter/archer-t3u/)，
  内置天线，USB-A / USB 3.0，USB ID `2357:012d`。原版 Zero 3W 没有 USB-A 母口；
  USB-C 1 供电，网卡接 USB-C 2（Host），有外壳或转接板引出的 USB-A 母口则可直插。
- 若已买 RTL8812BU，先用现有网卡验证。两款小卡都还没有在 Zero 3W 上验收；
  到货后先按 `lsusb` 核对 ID，再测 5 GHz WPA2 热点、双无线并发和 USB 复位。
  如果空间允许、需要对照不同驱动，较大的 **ALFA AWUS036ACM** 可作台架备选
  （[MT7612U、`0e8d:7612`](https://docs.alfa.com.tw/Support/Linux/MT7612U/)，主线 `mt76x2u`）。

## 安装与配置

在开发机运行 `scripts/cross-aarch64.sh`，把生成的
`target/aarch64-unknown-linux-gnu/release/aacourier` 与 `deploy/systemd/` 中的两个
文件复制到板子同一目录。在板上执行（首次安装时系统分区需要可写）：

```sh
getent passwd aacourier >/dev/null || sudo useradd --system --user-group \
  --home-dir /var/lib/aacourier --no-create-home --shell /usr/sbin/nologin aacourier
sudo install -d -m 0755 /usr/local/bin /etc/aacourier
sudo install -m 0755 aacourier /usr/local/bin/aacourier
sudo install -m 0644 aacourier.service /etc/systemd/system/aacourier.service
sudo install -m 0644 aacourier.conf /etc/aacourier/aacourier.conf
sudoedit /etc/aacourier/aacourier.conf
```

- `AA_LINK` 绑定手机侧 AP 的 IP。用模拟手机做台架测试也可改成
  `listen/127.0.0.1:5277`，或用 `tcp/<IP:端口>` 连已有的 AA TCP 服务。
- `CAR_TARGET=auto` 时通过 `CAR_OPTIONS="--car-iface 接口名"` 指定车机侧接口；
  使用固定 `IP:端口` 时，设置 `CAR_OPTIONS=`。
- 用 `ip route get <车机IP>` 核对出接口。`--car-iface` 选择 mDNS 发现接口；
  建立车机会话时仍由内核路由决定出口。

然后启动服务：

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now aacourier.service
journalctl -u aacourier.service -b -f
```

两端连接各自重试；系统启动时暂时没有 AP 地址或车机在线，都可在网络就绪后恢复。
进程异常退出由 systemd 重启。编辑配置后，用 `sudo systemctl restart aacourier.service`
应用。

## 只读根文件系统

- 守护进程唯一需要可写的持久化目录是 `/var/lib/aacourier`。其中 `pairing` 存
  HomeKit 本机私钥及配对关系，`pairing.cars` 存车机地址与身份的对应。systemd
  管理目录所有者和 `0700` 权限，服务新建的文件为 `0600`。
- 若板上 `/` 实际以只读方式挂载，先创建 `/var/lib/aacourier` 挂载点，将它或
  上级 `/var/lib` 放在**持久化可写**的分区上，并配置开机挂载。用
  `findmnt -T /var/lib/aacourier` 核对。`StateDirectory=` 可放开服务自身的只读
  沙箱，但不能让只读文件系统变成可写。
- 视频启动所需的编码配置存在内存；服务不启用视频、音频、导航落盘或输入文件。
  日志由 journald 接收，日志持久性取决于系统设置。
- 重启服务后应能用原配对记录重连。配对文件沿用 catplay 的原地写入；若写入期间整机
  掉电，记录可能损坏，届时可能要重新配对。需要保留配对时，应在已配对状态备份这两
  个文件，并按私钥保护备份。

本机验证：systemd 单元通过 `systemd-analyze verify`。在开发机用临时 systemd
用户服务和只读挂载隔离运行，确认状态文件以 `0600` 创建；发 `SIGKILL` 后服务自动
重启、重新监听 AA TCP、与重开的实验室车机建立 CarPlay 会话，并沿用原身份文件。
同样在只读根目录下，`paired_car_is_reached_with_pair_verify` 回归另验证了预存
配对可走 `/pair-verify`；首次写入真实配对及板上的系统级服务仍需实测。

## 手机侧无线引导的实现进度

`crates/aahost/src/wireless.rs` 提供 RFCOMM 上的凭据交换：车机发送监听 IP/端口，
手机请求热点信息，车机回复 SSID、WPA2 口令和 BSSID，最后读取手机的启动应答和
Wi-Fi 连接结果。帧头是两个大端 `u16`（protobuf 负载长度、消息编号）。顺序与
字段参考 aa-proxy-rs `send_params`，应答状态字段与 aasdk `aap_protobuf/aaw` 对照。
两个参考的 WPA2-Personal 编号不同：这里按 aa-proxy-rs 的实际发送路径使用 `8`，
aasdk 的无线定义复用了 TCP Wi-Fi 服务的枚举 `5`。字节测试使用手写向量，手机
接受的编号仍需实测。

### BlueZ 接入预研

[aa-proxy-rs 的 AA Wireless Profile](https://github.com/aa-proxy/aa-proxy-rs/blob/35a266dd31d2b2085053963de4ec38cf7b8dd0fe/src/bluetooth.rs#L4636-L4646)
由盒子注册为 RFCOMM 服务端（UUID `4de17a00-52cb-11e6-bdf4-0800200c9a66`，参考实现
使用通道 8），由手机发起 AA RFCOMM 连接。[BlueZ Profile API](https://bluez.readthedocs.io/en/latest/profile-api/)
可用 `ProfileManager1.RegisterProfile` 发布该服务；BlueZ 在 `Profile1.NewConnection`
交付设备路径和已连接的文件描述符。实现时需要处理 `RequestDisconnection`，并在 BlueZ
重启后重新注册；D-Bus 回调只接收连接，凭据交换在有整体时限的工作任务中运行。

1. 首先让手机侧 AP、DHCP 与 AA TCP 监听就绪。引导参数使用热点的实际 BSSID 与
   `LinkSupervisor::listen_addr()` 返回的手机侧 IPv4 和端口。BlueZ 配对服务通过
   [Agent API](https://bluez.readthedocs.io/en/latest/agent-api/)处理用户确认；首配窗口内
   才打开可发现/可配对。发送凭据前，确认请求来自选定控制器上的已配对、获授权手机。
2. 收到 RFCOMM 连接后交给 `aahost::wireless::bootstrap`。TCP 监听必须独立接收手机
   连入，以 TCP 上的 AA 握手和首帧确认投影，不能等蓝牙 `WifiConnectStatus` 成功后
   才开始接收。开发机集成测试用 Unix socket 模拟 RFCOMM，用动态回环端口跑真实 AA
   TCP/TLS 握手，覆盖手机在握手后才回报状态的顺序。
3. 已配对重连先试被动等待。[参考实现的主动触发路径](https://github.com/aa-proxy/aa-proxy-rs/blob/35a266dd31d2b2085053963de4ec38cf7b8dd0fe/src/bluetooth.rs#L6264-L6325)
   可对已知手机请求连接 HSP Audio Gateway（`00001112-0000-1000-8000-00805f9b34fb`），
   然后仍等待手机连入 AA RFCOMM。先用真手机判断是否需要这个触发；HSP 连接成功
   不能当作 AA 已连接，也不代表盒子要承担通话音频。

### 上板验收顺序

先只验证手机侧：使用板载蓝牙和 USB 热点，启动 `aacourier --link listen/<AP侧IP>:5277`
并按需用 `--video-dump` 验证首帧。开发机上的模拟器仍用自己的 `--link adb`，两边
不共享 adb 服务、投影端口转发或蓝牙控制器。这一步可以不连 CarPlay 车机。

- **首配**：确认手机搜到正确的蓝牙名 → 用户确认配对 → AA RFCOMM 到达 → WPP
  参数交换 → AP 关联、DHCP 分配 → AA TCP 连入与握手 → 首个视频帧。刷卡首次配置时
  先保留板载 Wi-Fi 的管理入口，独立确认 USB 热点可用再改车机侧 Wi-Fi。
- **冷启动重连**：保留 BlueZ 的配对记录（只读根部署时为 `/var/lib/bluetooth` 提供
  持久可写存储）。盒子断电重启，关闭首配窗口，手机保持蓝牙与 Wi-Fi 开启，不再手动
  选择设备；手机不发起 AA RFCOMM 时，再单独试主动触发路径。
- **定位耗时**：从板子上电开始记录 AP/监听就绪、配对、RFCOMM 到达、手机入网、TCP
  连入、AA 会话建立、首帧各时点。对应查看板上 BlueZ、AP/DHCP、AACourier 日志，
  不记录 WPA2 口令。`[link] 手机连入` 与 `[aacourier] 会话 #… 建立` 分别标记
  TCP 已接收和 AA 握手已完成。

BlueZ 运行时尚未接入；真实 Android 手机是否需要额外的蓝牙触发、是否发起 WPP
版本协商、是否接受当前 WPA2 枚举，都需实测。完成手机侧后，再测双无线并发和
车机侧是否另需蓝牙引导。
