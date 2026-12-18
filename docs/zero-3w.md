# Radxa Zero 3W 部署

面向带 systemd 的 arm64 Debian（glibc ≥ 2.30）。当前服务运行投影 TCP 监听和
CarPlay 转发；手机侧热点、DHCP 和车机侧 Wi-Fi 由外部准备。可选的
`aacourier-bluetooth.service` 通过 BlueZ 引导已授权手机。两块网卡
的角色可以对调；`AA_LINK` 填手机侧地址，`--car-iface` 填车机侧接口。

## 1 GB Zero 3W + RTL8812BU

这套组合可作为无桌面转接盒的首选台架配置。AACourier 直接转发 H.264；开发机
的高码率双屏回环压测在约 63 Mbit/s 下所有视频帧均到达，守护进程峰值内存约
18 MiB（见 [压测记录](wireless-protocol.md#821-高码率双屏转发压测2026-12-13)）。
板载 AIC8800D80 的无线 AA 已在 Radxa Bookworm b1 上验证，双无线吞吐仍需实测。

- 若使用 [Armbian Debian Minimal（current，6.18 系列）](https://armbian.com/boards/radxa-zero3)，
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
`target/aarch64-unknown-linux-gnu/release/aacourier` 与 `deploy/systemd/` 中的
`aacourier.service`、`aacourier.conf`复制到板子同一目录。在板上执行（首次安装时系统分区需要可写）：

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

## 上电自动连接与换机时序（设计，待冷启动和真车验收）

目标：完成一次授权后，盒子随车上电，无需操作手机或车机。先挂载持久数据，确认
本机身份可读，再启动 Courier。手机和车机分别维护连接；只在转发时要求两侧都就绪。
不要用全局 `network-online.target` 等待将由蓝牙引导的网络，也不要让手机缺席阻塞车机。

- **保存两套关系**：BlueZ 保存盒子与各手机、车机的绑定。车档案还要关联车机蓝牙身份、
  NetworkManager 连接 UUID、HomeKit 配对身份及发现线索，按车缓存主屏和仪表参数。
  昵称、历史 IP、mDNS 实例名只用于查找，连接时校验已配对身份并用 `/info` 更新屏幕能力。
  `--car auto` 按配对身份选车（见下文）。蓝牙身份和 HomeKit 身份间的跨协议关联仍待实车验证。
  部署时应确保数据分区在服务之前挂载，避免挂载失败后创建替代身份。
- **蓝牙常开可连接**：经典蓝牙保持 Page Scan，普通重连关闭 Inquiry Scan 和新配对；
  同时允许盒子主动连接已知设备。首次添加车机或手机时分别开启限时窗口，逐一确认，
  窗口结束回到可连接状态。主动搜索车机、被其他设备发现、接受已配对设备回连是三件事。
  在控制器初始化、配对窗口关闭和 BlueZ 重启后复核实际 Page Scan，不能只看 Powered。
- **独立热点**：并行启动手机侧 AP、DHCP、AA 监听与车侧蓝牙/Wi-Fi。车机先到时维持
  CarPlay，等已知手机或提示添加新手机；只在可配对时显示实际蓝牙设备名。手机先到时
  接收 AA；车机到达后补关键帧及完整路线，仪表声明不匹配才重建 AA。
- **共享车机热点**：并行准备蓝牙与监听配置，先取得车机热点凭据并入网，再以板子在
  该网络的实际地址监听，核实手机能访问后才发 WPP。车机热点的 BSSID 不能用板端
  STA 地址代替。当前 `bluez_aa.py` 只适用于板子自己开 AP；共享模式尚未实现。
- **掉线与换机**：一端掉线只重试该端，网络丢失时重建受影响的两端。手机在场以最近
  成功投影者优先，失败再轮询；用户显式换机时暂停召回旧手机。蓝牙 ACL、WPP 成功、
  AA TCP、媒体首帧分别计时；不能把蓝牙还连着当作投影仍在线。车机如果需要蓝牙唤醒，
  还要在入网前接通车侧经典蓝牙 iAP2 引导，单靠 AirPlay 重试不足以唤醒它。

验收覆盖：双端已就绪时上电、车机晚到、手机晚到、首次配对、两台手机同车、各端独立
掉线、整机断电后保留身份。每项记录上电到首帧、是否需要触屏确认及重连次数。

## 手机侧无线引导的实现进度

`crates/aahost/src/wireless.rs` 提供 RFCOMM 上的凭据交换：车机发送监听 IP/端口，
手机请求热点信息，车机回复 SSID、WPA2 口令和 BSSID，最后读取手机的启动应答和
Wi-Fi 连接结果。帧头是两个大端 `u16`（protobuf 负载长度、消息编号）。顺序与
字段参考 aa-proxy-rs `send_params`，应答状态字段与 aasdk `aap_protobuf/aaw` 对照。
两个参考的 WPA2-Personal 编号不同：这里按 aa-proxy-rs 的实际发送路径使用 `8`，
aasdk 的无线定义复用了 TCP Wi-Fi 服务的枚举 `5`。字节测试使用手写向量；S25 实机接受了 `8`。

### 官方 Bookworm 的上电准备

下面的配置用于专用 Zero 3W（官方 Bookworm b1，板载蓝牙为 ttyS1/hci0）。先确认独立
有线 SSH 的地址写在 NetworkManager 持久配置里，并用新连接实测；仅用 `ip addr add`
添加的地址不能用于重启恢复。先安装守护进程，准备好下节的 `ap-key`，再启用以下组件。

- 手机侧 AP 使用 NetworkManager 保存的 WPA2 AP 配置，指定接口、手动 IPv4（默认
  `192.168.50.1/24`）、`never-default` 和高于同一接口 STA 的自动连接优先级。用
  `nmcli connection modify <热点配置名> connection.autoconnect yes connection.autoconnect-priority 100`
  保存；核实配置已写到 `/etc/NetworkManager/system-connections/`，口令与 `ap-key` 一致。
  独立 `dnsmasq` 服务只在该接口提供 DHCP，租约放在 `/run`，`AA_DHCP_RANGE` 须与热点
  同网段。若网络已自带 DHCP（如 NetworkManager 的 shared 模式），跳过 DHCP 服务。
- 原厂复位单元的 drop-in 只在执行官方 UART 复位前解除板载 `bt_default` 的软阻止，
  由 sysfs 平台路径和名称定位，避免波及 USB 设备。原厂工具报告 UART 超时才重试，
  最多五次；挂接前完成，已有 ttyS1 控制器时拒绝执行。仅在上述硬件和服务布局匹配时安装。
- `aacourier-connectable.timer` 启动后每约 30 秒复核 hci0 的 connectable 策略和 PSCAN 标志。
  缺 Page Scan 时用 `btmgmt` 启用 connectable，保留配对窗口的控制权。板上手动核对 HCI Read Scan Enable：
  Powered 已为 yes 时读回 `05 19 0c 00 00`，启用后末字节为 `02`，Discoverable 和
  Pairable 仍为 no。此检查需要 BlueZ 工具 `btmgmt`、`hciconfig` 和 `busctl`。

```sh
sudo install -m 0755 deploy/connectable deploy/unblock-onboard-bt deploy/reset-onboard-bt /usr/local/libexec/aacourier/
sudo install -Dm 0644 deploy/systemd/rsetup-aic8800-reset@ttyS1.service.d/10-aacourier.conf \
  /etc/systemd/system/rsetup-aic8800-reset@ttyS1.service.d/10-aacourier.conf
sudo install -m 0644 deploy/systemd/aacourier-connectable.* deploy/systemd/aacourier-dhcp.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now aacourier-connectable.timer aacourier-dhcp.service
```

### 蓝牙配对与换手机

板子在 `hci0` 上提供 AA Wireless，手机身份来自 BlueZ 的绑定和信任记录，配置里
不填写手机名称、地址或型号。先按上文安装守护进程并启动 AP、DHCP，确认 `AA_LINK`
是 `listen/<AP IPv4>:<端口>`（不能填通配地址），`AA_AP_IFACE`、`AA_AP_SSID`
与实际热点一致。以下步骤需要 BlueZ、`python3-dbus` 和 `python3-gi`，从仓库根目录
执行；交叉编译产物和部署文件须先复制到板子。`/etc/aacourier/ap-key` 为热点的
单行 WPA2 口令文件（root 所有、0600），由 systemd 作为凭据传给引导助手。

```sh
sudo install -m 0755 target/aarch64-unknown-linux-gnu/release/aac-wpp \
  target/aarch64-unknown-linux-gnu/release/aac-iap2 /usr/local/bin/
sudo install -d /usr/local/libexec/aacourier
sudo install -m 0644 deploy/bluez_aa.py deploy/bluez_car.py deploy/roles.py deploy/shared_wifi.py \
  deploy/pair_phone.py /usr/local/libexec/aacourier/
sudo install -m 0755 deploy/recover-onboard-bt /usr/local/libexec/aacourier/
sudo install -m 0644 deploy/systemd/aacourier-bluetooth.service \
  deploy/systemd/aacourier-pair-phone.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now aacourier-bluetooth.service
```

**添加新手机**：管理员或未来的配对按钮只需触发一次
`sudo systemctl start aacourier-pair-phone.service`。在手机上选盒子实际的蓝牙设备名，
确认蓝牙配对和 AA 首次授权。板端只在 120 秒窗口内自动接受第一个数字比较请求；
收到该设备的 `Paired` 事件后才信任，随即关闭窗口。窗口不设开机自启；现场用户
无需在盒子上输入数字。`journalctl -u aacourier-pair-phone.service -n 12` 可查看结果。
需要在板端核对数字或扫描车机时，仍可直接运行 `pair_phone.py`。

**两台已配对手机换机**：在目标手机上选择已配对的盒子，再从当前手机退出 Android Auto。
普通蓝牙连接不会抢占 AA；退出后可在目标手机主动发起投影，无需删绑定或重配。
关闭旧手机蓝牙不一定会停止已建立的 Wi-Fi 投影，应退出 AA 或断开旧手机的 Wi-Fi。

**新配对遇到 `Authentication Failure (0x05)`**：若确认是板端正向应答数字比较后失败，
先结束所有投影和蓝牙连接，再执行 `sudo /usr/local/libexec/aacourier/recover-onboard-bt`，
成功后重新打开配对窗口。只适用于官方 Bookworm 的 ttyS1/hci0，不删除已配对设备。

**已配对手机**：不用重新配对。服务只向本控制器上 `Paired`、`Trusted` 且未被阻止的
设备交付凭据。没有投影时依次尝试已授权手机。已成功投影、且声明 HFP Audio Gateway
的手机优先用 `ConnectProfile` 唤醒经典蓝牙，服务不可用时下一轮退回普通 `Connect`。
`Device1.Connected` 也可能只有 LE，不能据此跳过唤醒。引导进程不主动拆蓝牙连接。新手机配对窗口内
暂停主动召回。一次只处理一个 WPP，成功后最多留 20 秒等 TCP；已有 AA TCP 会话时拒绝
新的引导。此策略管理蓝牙凭据交付，不把 Wi-Fi 地址当作蓝牙身份。只读根部署须保留
`/var/lib/bluetooth`。多机状态机测试：`/usr/bin/python3 -B -m unittest discover -s deploy`。

### 角色隔离和自动选车

`devices.json` 在 `/var/lib/aacourier` 下按本机蓝牙身份区分各设备。新手机需要 BlueZ
手机类别或图标；车机配件 EIR 或 iAP2 服务端 UUID 优先于手机类别，阻止向其交付 AA
热点凭据。历史角色不跳过当次授权，冲突时不自动改绑。手机在同一次 WPP 成功且观察到
新的 `aa-ready` 握手事件后才记为上次使用的手机；连接失败轮询下一台。该事件由安装的
`aacourier.service` 写到 `/run/aacourier`，旧服务升级需同时更新它。它用于单引导窗口
内的时间关联，不是蓝牙到 Wi-Fi 的密码学身份绑定。

**可选车侧蓝牙引导（实验）**：默认关闭。仅双网卡场景把 `CAR_BT_IFACE` 设为独立的车侧
Wi-Fi 接口，和 `--car-iface` 一致；不能复用 `AA_AP_IFACE`。需要 NetworkManager，服务用户
须有权限管理相应 Wi-Fi 连接。先让车机进入添加设备模式，执行
`sudo /usr/bin/python3 -B /usr/local/libexec/aacourier/pair_phone.py --scan-car`。
它只查找经典蓝牙 CarPlay 配件或 iAP2 服务端候选，多个候选不盲选，仍需数字确认。

车侧同时注册两种 RFCOMM 方向：盒子主动连接车机的 `…caff`，或接收车机连入盒子的
`…cafe`（DiPlay 使用后者）。两者共用一路 `aac-iap2` 引导，收到 `0x5703` 后才向
NetworkManager 请求入网。两种方向都要求设备已配对、可信、未被阻止。未公开车机服务的已绑定设备可从 `…cafe` 进入识别；只有对端以配件角色交付有效 `0x5703` 才确认车机角色。已有 AA 手机角色不会被覆盖。当前只支持
WPA2 过渡类型、8–63 字节口令。口令经私有管道交给 NetworkManager，本地蓝牙记录中
不存口令；连接 UUID 由控制器及配件身份派生，不替换已占用的接口，不抢默认路由。
车侧 iAP2 使用现有的宽放认证，**只确认协议角色，不验证配件证书**；不会据此放开媒体。
已在单板验证 AA 与车侧 Profile 同时注册，并用模拟车机字节流驱动 ARM64 引导助手
完成 SYN、识别、凭据交接及 NetworkManager 参数组装；真实车机回连方向、入网及其权限需现场验证。

**AirPlay 自动选择**：优先匹配 TXT `pi` 对应的已配对 HomeKit 身份；缺少 `pi` 时根据
`pairing.cars` 里的实例名找身份。多个已知车机优先最近成功的。若已有绑定却没找到
匹配端点，等待而不改绑。无绑定时必须只有一台声明屏幕和车载能力的候选。已经绑定的
车机必须通过 `/pair-verify`；身份错误、明文降级时不投递、不解绑。自动发现不接受
明文接收器；明文实验室模式需显式指定地址且不带该车的配对记录。已验证车机的厂商、
型号、屏幕尺寸和会话特征按身份存入 `pairing.car-<UUID>.json`，实际能力仍以 `/info` 为准。

### BlueZ 与 TCP 时序

[aa-proxy-rs 的 AA Wireless Profile](https://github.com/aa-proxy/aa-proxy-rs/blob/35a266dd31d2b2085053963de4ec38cf7b8dd0fe/src/bluetooth.rs#L4636-L4646)
由盒子注册为 RFCOMM 服务端（UUID `4de17a00-52cb-11e6-bdf4-0800200c9a66`，参考实现
使用通道 8，本实现使用 BlueZ 动态分配），由手机发起 AA RFCOMM 连接。[BlueZ Profile API](https://bluez.readthedocs.io/en/latest/profile-api/)
可用 `ProfileManager1.RegisterProfile` 发布该服务；BlueZ 在 `Profile1.NewConnection`
交付设备路径和已连接的文件描述符。服务处理 `RequestDisconnection`，BlueZ 重启后由 systemd 重启引导进程重新注册。
D-Bus 回调只接收连接，凭据交换在独立 `aac-wpp` 进程中运行，超时约 30 秒。

1. 首先让手机侧 AP、DHCP 与 AA TCP 监听就绪。引导参数使用热点的实际 BSSID 与
   `LinkSupervisor::listen_addr()` 返回的手机侧 IPv4 和端口。BlueZ 配对服务通过
   [Agent API](https://bluez.readthedocs.io/en/latest/agent-api/)处理用户确认；首配窗口内
   才打开可发现/可配对。发送凭据前，确认请求来自选定控制器上的已配对、获授权手机。
2. 收到 RFCOMM 连接后交给 `aahost::wireless::bootstrap`。TCP 监听必须独立接收手机
   连入，以 TCP 上的 AA 握手和首帧确认投影，不能等蓝牙 `WifiConnectStatus` 成功后
   才开始接收。开发机集成测试用 Unix socket 模拟 RFCOMM，用动态回环端口跑真实 AA
   TCP/TLS 握手，覆盖手机在握手后才回报状态的顺序。
3. 保留手机主动连入 AA RFCOMM 的路径。板上复测时普通 `Connect` 出现仅 LE 连接，
   S25 报 `waitForHeadUnitConnected timeout`。对该机声明的 HFP AG
   （`0000111f-0000-1000-8000-00805f9b34fb`）发起 `ConnectProfile` 后出现 BR/EDR ACL，
   随即收到 AA RFCOMM。不要将它和 HSP AG（`00001112-…`）混用。HFP 连接本身不代表
   投影已建立；本轮系统仍有 WirePlumber 提供本机蓝牙配置文件，精简图形服务时须复测。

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

2026-12-18：Zero 3W 官方 Bookworm b1（6.1.84、BlueZ 5.66）和 S25 实测，板载
AIC8800D80 在启动复位超时后曾报 SSP `0x05`；解除 `bt_default` 软阻止、执行官方
复位并重新挂接 UART、重启 BlueZ 后配对成功。保留绑定后普通蓝牙重连即可引导，
不需要固定 RFCOMM 通道或手机地址。首场 TCP 比 WPP 成功应答早约 64 ms，后续也观察到
相反次序。同板实验室车机已收到双屏和导航信件。每隔几分钟出现的 `PeerClosed` 可由
音频和视频的累计 ACK 分别触发；改成逐条确认后，同一连接持续至少 833 s，媒体和仪表
均越过 8192，见[协议记录 §8.22](wireless-protocol.md#822-真机每隔几分钟断开av-确认数2026-12-18)。
另一次 `Stalled`、双无线并发和真实车机仍需验证。


**软件重启验收（2026-12-18）**：首次重启发现两个问题：`ProtectSystem=strict` 下
`dnsmasq` 不能写默认 PID 文件（改用 `--pid-file=`，由 systemd 跟踪前台进程）；手机仅有
LE 连接，改用上面的 HFP AG 唤醒。第二次 `systemctl reboot` 后未操作手机，也未提前
登录 SSH。按启动内核的单调时钟记录：

| 启动后 | 事件 |
|---:|---|
| 11.41 s | Courier 和独立 DHCP 服务启动 |
| 13.13 s | AA Wireless 注册完成 |
| 15.54 s | AP 地址可绑定，AA 开始监听 |
| 18.03 s | 对已知手机请求 HFP AG |
| 19.19 s | 手机连入 AA RFCOMM |
| 24.88 s | DHCPACK |
| 25.29 s | AA 会话建立（11 通道配置） |
| 31.53 s | 第一条已连接心跳：主屏 69 帧、仪表 90 帧、媒体 93 个事件 |
| 51.78 s | 首次 SSH 登录 |

服务重启次数均为零；BlueZ 绑定密钥、信任和手机角色记录保留，有线 SSH 地址恢复。
心跳给出首帧时刻的上界。板上仍配置固定回环实验室车机地址和 `--cluster-display`，
此次验证的是手机侧自动恢复。断电上电的冷启动和真实车侧引导需另测。

**手机晚到（同日）**：S25 关闭蓝牙、保持 Wi‑Fi 开启，盒子软件重启。AA 从内核启动
后 15.12 s 开始监听。5 分钟后仍待命，Courier、DHCP 和蓝牙助手均无进程重启。用户仅
打开蓝牙，盒子下一轮尝试唤醒手机后收到 RFCOMM；距手机发出蓝牙开启请求约 21 s，
约 27 s 后 AA 会话建立，约 34 s 后的心跳已经收到主屏 64 帧、仪表 103 帧和媒体 108
个事件。会话建立时盒子已启动 374.53 s。此轮未接入车机。

**断电冷启动（同日）**：正常关机后由现场拔插电源，S25 保持蓝牙和 Wi-Fi 开启。新启动
中有线管理地址和 AP 恢复，18.75 s 收到 RFCOMM，24.63 s DHCPACK，25.07 s 自动建立
AA 会话；31.01 s 的心跳已收到主屏 63 帧、仪表 100 帧和媒体 103 个事件。原厂 UART
复位仍曾超时，但后续 `hciattach`、HFP 唤醒及 AA 均成功。首次 Page Scan 检查遇到
BlueZ 尚未发布 `Adapter1`，已改成有界等待；更新部署后在同一会话上核实了 PSCAN，
可发现与新配对仍关闭。这一时序修正尚未再做断电复验。


**第二部手机（S22）首配（同日）**：断电冷启动后，原厂 UART 复位超时的那次启动仍能
用 S25 的已有绑定投影，但 S22 两次新配对均失败。抓包确认板端已正向回复数字比较，
随后控制器报 SSP `Authentication Failure (0x05)`，未产出 Link Key。停止 AA 蓝牙助手，
解除板载 UART 挂接并成功执行官方复位，再启动挂接、BlueZ 和 AA 蓝牙助手后，S22 仅在
手机上确认即完成配对，约 6.4 秒后建立 AA 会话，主屏与仪表均出画面。板上保留两台手机
绑定和各自角色，S22 成为最近成功投影者。S25 恢复蓝牙和 Wi-Fi 时，S22 的原会话继续。

**换回 S25**：关闭 S22 的蓝牙和 Wi-Fi 后，当前会话随保活超时结束。盒子后台轮询期间
出现 BlueZ 重连失败和超时；用户随后在 S25 上手动发起连接，约 6.35 秒从 RFCOMM 到
AA 会话建立。无需重配，S22 的角色保留，最近成功投影者切回 S25。这一轮验证的是用户
选择后的接棒，不能据此认定无人操作也会自动接棒。

**已有投影时从另一台手机点连接**：S25 正在投影时，用户在已绑定的 S22 上手动连接
盒子的蓝牙设备。BlueZ 同时显示两台设备已连接，但未见 S22 发起 WPP，S25 保持原 AA
TCP 会话和双屏/媒体数据。因此手机蓝牙设置中的「已连接」不会主动切换投影。

S25 手动退出后，S22 的 RFCOMM 在旧会话结束约 0.13 秒后到达，新 AA 会话约 5.1 秒后
建立，双屏恢复。此时 WPP 成功后，TCP 先进入已连接状态、AA 握手随后完成，暴露了角色
助手提前清除待确认超时的问题。已将 TCP 等待与身份确认期限分开，并加入顺序回归测试；
更新蓝牙助手时已有 S22 投影保持原 TCP 连接。实际换机后的偏好写入仍需复验。

反向从 S22 切回 S25 时，因手机操作过程，S22 退出后短暂重新建立了一次约 11 秒的
AA 会话，随后 S25 接入。S25 双屏与媒体正常，两台手机记录均保留。S25 新握手完成后
约 1 秒，偏好文件重新写入，最近成功投影者为 S25；角色存储只有偏好变化才写盘。


S22 首配失败时，原厂 UART 复位在当次冷启动已报超时。已有 S25 密钥能继续用于重连，
而 S22 的新 SSP 在板端正向确认后仍报 `0x05`；随后成功执行原厂复位，S22 配对通过。
这表明复位是有效恢复手段，尚未定位到芯片内部的失败原因。开机流程现在在挂接前对
原厂超时做有界重试；错误码仍全部失败时由 systemd 记录，并保留原厂挂接的回退行为。
复位不由任意手机的配对失败触发，避免投影中途重置控制器。

**UART 重试断电复验**：首次复位在启动后 11.13 s 超时，自动重试后于 12.28 s
成功，12.46 s 完成挂接，Page Scan 开启；有线 SSH 恢复。实际接入的是 S22，22.12 s
收到 RFCOMM，28.16 s 建立 AA，30.96 s 的心跳已有主屏 60 帧和仪表 32 帧。沿用既有
绑定，本轮未添加新设备。无线引导助手曾因 `org.bluez` 尚无所有者重启一次；已添加
对 `Adapter1` 就绪的有界等待并完成回归，部署未打断 S22 投影。

**DiPlay / 家庭 Wi-Fi 台架**：Moto 从 `…cafe` 连入，SYN 选择控制会话 `0x0a`；先识别，
再认证。16 字节测试挑战使 DiPlay 在 `0xAA02` 后关闭链路，改成 MFi v3 所需的 32 字节后
收到 `0xAA03` 和 `0x5703`。板载 AP 已暂停，板子在凭据到达后才提交临时 NetworkManager
连接，约 2.6 秒获得家庭网 DHCP 地址，未设置默认路由。报错发生在自动入网之后：当前助手
交付凭据后退出，尚未实现 DiPlay 等待的 `0x4300` Availability / `0x4301` StartSession
交换。这一轮只证明自动入网，未建立 AirPlay/CarPlay 会话。

补测 `0x4300/0x4301` 后，DiPlay 交付 AirPlay 端点，板子从未入网状态自动取得 DHCP
地址，再连接该端点。DiPlay 0.2.22 的诊断报告显示：首次 SETUP 和 `/info` 通过，
HomeKit 配对后控制连接启用加密；同一条 RTSP 连接上第二次 SETUP 返回 500，未开启
媒体。DiPlay 公开实现的 `handleSetup` 每次都调用 `NtpClock.listen()`，后者在已启动
时抛 `NtpClock is already running`；这是与报告匹配的候选，需 Moto 端异常栈确认。

DiPlay 台架对照进一步验证：先在新 RTSP 连接上用已配对身份做 `/pair-verify`，只发
一次加密 SETUP。DiPlay `/info` 响应有 9099 字节的加密记录（其实现上限 16 KiB），
catplay 原接收上限 1422 字节；扩展台架接收上限后，响应的浮点数 `-1.0` 又被整数
字段拒绝。临时构建允许范围内、可精确表示的整值浮点转为 `i8` 后，板端报告 DiPlay
车机会话建立、一个显示屏。此对照复用了此前自动获得的 Wi-Fi，未接 AA 上游，未验证
画面或音频。三个 AirPlay 兼容修改只在临时源码副本，仓库 vendor 未动。

**家庭网全链路与反向触摸**：板载 AP 停止后，Zero 3W 沿用从 DiPlay iAP2 自动取得的
家庭网络，用该网络的实际 BSSID 引导 S22。DiPlay 主屏声明 2400×1080，AA 选择
1920×1080 档位，视频、触摸声明和反向坐标换算一致。车侧媒体流建立后发送 RECORD；
此前事件通道已建立但点击不产生输入。补发 RECORD 后，在 Moto 点 AA 应用列表，板端
记录两条 12 字节 `hidSendReport` 和两条成功发送的 ch3 `INPUT_REPORT`，Moto 显示
应用列表。车机按键与旋钮仍待真机操作验收；家庭网长时运行中曾有 AA 保活超时后重连。


### 共享 Wi-Fi 台架服务

`scripts/build-diplay-aarch64.sh` 在独立构建树应用台架 AirPlay 兼容补丁（首个 SETUP 前配对、
接收不超过 16 KiB 的控制记录、接收精确匹配整数的 `i8` 字段）。普通构建与 vendor 源树不变。
把该目录 release 的 `aacourier`、`aac-iap2`、`aac-wpp` 及部署脚本安装到板子。
`deploy/shared_wifi.py` 与蓝牙助手放在同一目录，将 `aacourier-shared.service` 安装到
systemd 并选择启用它，替代热点模式的 `aacourier.service`、`aacourier-bluetooth.service`
及 `aacourier-dhcp.service`。共享接口沿用 `AA_AP_IFACE`，由管理员在切换模式时停止该
接口自启的已保存连接并释放接口。服务拒绝替换仍在使用的其他 Wi-Fi。共享服务需要
NetworkManager 入网权限，台架单元使用系统服务账号 root，运行目录仅服务可读写。

```sh
sudo deploy/install-shared.sh target/diplay/aarch64-unknown-linux-gnu/release
# 如需保留当前网络直到关机：加 --next-boot，冷启动时再切换服务。
```


- 盒子发 `0x5702`，收到对端配件识别与 `0x5703` 才认定车侧并加入网络；用的是经当前
  BlueZ 控制器验证已绑定且信任的设备。谁拨 RFCOMM 只决定入口和握手顺序。
- 车机主动连入时从 `0x4301` 读取同网段端点；旧式主动连接模式用 AirPlay mDNS。
  板子从 NetworkManager 获取 DHCP 地址及当前 AP 的 BSSID 再引导 AA，凭据是临时
  文件，配置不填设备 ID、MAC、SSID、IP 或车机端口。
- HomeKit 配对记录持久保存，车侧 Bluetooth 角色不能替代 HomeKit 验证。共享服务
  停止时收回自己激活的连接，保留有线管理入口。当前仅支持 IPv4 端点和 WPA2 口令。
