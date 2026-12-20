# Radxa Zero 3W 部署

面向带 systemd 的 arm64 Debian（glibc ≥ 2.30）。实测配置为 1 GB Zero 3W、Radxa 官方
Bookworm b1、板载 AIC8800D80 和用于独立有线管理的 RTL8153。按网络拓扑选择服务：

- **单网卡共享模式（DiPlay / BMW）**：`aacourier-shared.service` 从车机取得 Wi-Fi 凭据，
  加入该网络后引导手机。见下文[共享 Wi-Fi 服务](#共享-wi-fi-服务)。
- **独立热点模式**：准备手机侧 AP、DHCP 和车机侧 Wi-Fi，使用 `aacourier.service` 与
  `aacourier-bluetooth.service`。`AA_LINK` 填手机侧地址，`--car-iface` 填车机侧接口。

## 双网卡候选：1 GB Zero 3W + RTL8812BU

这套组合尚未上板验证。AACourier 无需视频转码；开发机的 H.264 双屏回环压测在约 63 Mbit/s 下所有视频帧均到达，守护进程峰值内存约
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

## 上电自动连接与换机时序（共享模式完整冷启动待验收）

目标：完成一次授权后，盒子随车上电，无需操作手机或车机。先挂载持久数据，确认
本机身份可读，再启动 Courier。手机和车机分别维护连接；只在转发时要求两侧都就绪。
不要用全局 `network-online.target` 等待将由蓝牙引导的网络，也不要让手机缺席阻塞车机。

- **保存两套关系**：BlueZ 保存盒子与各手机、车机的绑定。车档案还要关联车机蓝牙身份、
  NetworkManager 连接 UUID、HomeKit 配对身份及发现线索，按车缓存主屏和仪表参数。
  昵称、历史 IP、mDNS 实例名只用于查找，连接时校验已配对身份并用 `/info` 更新屏幕能力。
  `--car auto` 按配对身份选车（见下文）。蓝牙身份和 HomeKit 身份间的跨协议关联仍待实车验证。
  部署时应确保数据分区在服务之前挂载，避免挂载失败后创建替代身份。
- **蓝牙常开可连接**：经典蓝牙保持 Page Scan，允许已配对设备回连。共享模式仅在两端
  均已就绪时关闭 Inquiry Scan，新配对仍需单独开窗。首次添加车机或手机时分别开启限时窗口，逐一确认，
  窗口结束回到可连接状态。主动搜索车机、被其他设备发现、接受已配对设备回连是三件事。
  在控制器初始化、配对窗口关闭和 BlueZ 重启后复核实际 Page Scan，不能只看 Powered。
- **独立热点**：并行启动手机侧 AP、DHCP、AA 监听与车侧蓝牙/Wi-Fi。车机先到时维持
  CarPlay，等已知手机或提示添加新手机；只在可配对时显示实际蓝牙设备名。手机先到时
  接收 AA；车机到达后补关键帧及完整路线，仪表声明不匹配才重建 AA。
- **共享车机热点**：并行准备蓝牙与监听配置，先取得车机热点凭据并入网，再以板子在
  该网络的实际地址监听，核实手机能访问后才发 WPP。车机热点的 BSSID 不能用板端
  STA 地址代替。共享模式由 `bluez_aa.py --shared` 和 `shared_wifi.py` 协调。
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

**两台已配对手机换机**：先从当前手机退出 Android Auto，再在目标手机上选择盒子的蓝牙名称，
主动发起投影。无需删绑定或重配。普通蓝牙连接不会抢占 AA；仅关闭旧手机蓝牙可能保留 Wi-Fi 投影。

- 手机在 AA 控制通道发出 `ByeByeRequest`（`USER_SELECTION` 或 `DEVICE_SWITCH`）时，
  盒子回复 `ByeByeResponse`，暂停主动唤醒手机 **30 秒**。共享模式恢复可发现，仍只接受
  已授权手机。窗口内谁先发起有效引导谁先接入，旧手机自己发起连接也可以。没有手机接入时，
  到期恢复轮询；正在进行的引导、配对或投影仍优先。新 AA 握手完成后，旧窗口失效。
- 直接断 Wi-Fi、TCP 关闭、保活超时和视频重配不会单独触发换机宽限期。有些手机退出时可能只断开
  传输；这种情况下仍可换机，但盒子可能较早尝试自动重连。
- 排查时看 `journalctl -b -u aacourier-shared -o short-monotonic` 中的 `UserDisconnect` 和
  “暂停主动召回”。`aa-switch` 只在当前监听地址、`aa-ready` 会话标识和有效期均匹配时生效，
  由引导进程一次性领取，不写入持久配置。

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
完成 SYN、识别、凭据交接及 NetworkManager 参数组装；独立 STA 的入网权限仍待验证。BMW 共享模式实测由车机连入 `…cafe`。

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
应用列表。该轮未验证旋钮（后续在 BMW 验证）；家庭网长时运行中曾有 AA 保活超时后重连。


### 共享 Wi-Fi 服务

`scripts/build-diplay-aarch64.sh` 在独立构建树应用 AirPlay 兼容补丁，处理 DiPlay 的配对顺序、
控制记录长度和整值浮点字段，以及 BMW 的 SETUP 接口标识、副屏缺省字段和 iAP2 全零计时参数。
普通构建与 vendor 源树不变。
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
- 车机主动连入时优先从 `0x4301` 读取同网段端点，等待 5 秒仍未收到则使用 AirPlay mDNS。
  板子从 NetworkManager 获取 DHCP 地址及当前 AP 的 BSSID 再引导 AA，凭据是临时
  文件，配置不填设备 ID、MAC、SSID、IP 或车机端口。
- HomeKit 配对记录持久保存，车侧 Bluetooth 角色不能替代 HomeKit 验证。共享服务
  停止时收回自己激活的连接，保留有线管理入口。当前仅支持 IPv4 端点和 WPA2 口令。


### 自动选码与断链可发现

共享模式使用 `aacourier-shared.service`，升级时通过上述安装脚本同步更新 Rust 程序和蓝牙助手，
确保蓝牙与 AirPlay 共用本次设备 UUID。已有连接由服务管理；修改
`/etc/aacourier/aacourier.conf` 后用 `sudo systemctl restart aacourier-shared` 生效。

| 设置 | 行为 |
|---|---|
| `AAC_VIDEO_MODE=auto`（默认） | 依据 `/info` 的宽、高分别选择容纳画面的最小 AA 档位，优先已成功的设备组合。 |
| `AAC_VIDEO_MODE=1440p` | 最高 2560×1440，车机不接受 HEVC 时回退 AVC。 |
| `AAC_VIDEO_MODE=h264` | 不请求 HEVC，主屏最高 1920×1080；车机无报错却静默黑屏时可手动使用。 |
| `AAC_VIDEO_MODE=retry` | 暂时跳过已有偏好，从最高可用档重试，稳定后更新偏好。重试完成后恢复 auto。 |
| `AAC_MAIN_ONLY=1` | 不申请第二路屏幕，正常转发导航信件。默认跟随车机；不要与 `--cluster-display` 同用。 |

以 2732×794 为例，车机接受 HEVC 才尝试 3840×2160 → 2732×794，其次
2560×1440 → 2560×744，最后 H.264 1920×1080 → 1920×558。未接受 HEVC 时直达
H.264；不超过 1920×1080 的常规主屏用 H.264。`AAC_MAIN_NATIVE=0` 是未设置
`AAC_VIDEO_MODE` 时的旧兼容开关。排版、SPS 裁剪和触摸映射使用同一个显示方案。

主屏 SETUP 应答后手机在首个关键帧之前断开，或 HEVC 启动 12 秒还没有关键帧，
以及启动时主屏参数集或推送明确失败时，下一次 AA 握手降一档；视频配置随手机切换，
不因导航停订重建媒体。已出图后的静屏、普通断链和主动重配不视为编码拒绝。无身份的
重试仅保留短期内存档位。关键帧已进入主屏发送队列且 5 秒后两端仍在线，才将偏好原子
保存到配对目录的 `video-<车机标识>-<手机标识>.json`，不重复写相同内容。优先使用
HomeKit 车机标识与 AA 实例标识摘要；共享模式还可使用车侧蓝牙档案 UUID 和本次
WPP 提示。标识仅作偏好索引，不参与身份授权。屏幕尺寸或 HEVC 能力变化时重新选择；
手动限制模式不覆盖自动偏好。发送成功不代表车机物理显示成功。

**蓝牙**：手机首个主屏关键帧、车机 AirPlay 内 iAP2 认证完成分别建立 `aa-online`、
`car-online`，存放在 `/run/aacourier-shared/`。共享助手每秒核对存活的子进程 PID；
任一端未就绪时续期 15 秒的经典蓝牙可发现状态，两端在线时隐藏。控制器仍保持 Page Scan，
已配对设备可重连。BlueZ 的连接标志、Wi-Fi、TCP 和 `aa-ready` 握手事件都不能代替投影状态。
共享服务还会检查并补齐 CarPlay 手机侧 EIR UUID，保留已有蓝牙服务。

添加新设备时运行 `sudo systemctl start aacourier-pair-phone.service`，按实际蓝牙名称
选择盒子并在对端确认。配对窗口独占蓝牙可见性，最多 120 秒，配对完成立即关闭新配对，
随后恢复按会话显示或隐藏。`bluetoothctl show` 查看 `Discoverable` 与 `Pairable`，
两项含义不同。普通断链仅改变可发现性，不开放新配对。

**工作室验收（2026-12-20）**：Zero 3W 原生运行 `native_screen`、`video_fallback` 和
`forward` 共 7 项。假手机在两次主屏 SETUP 后拒绝 HEVC，第三次 SDR 改为 H.264，
同一实验室车机会话只打开一次主屏流。用独立的模拟会话标记驱动板载控制器，四种组合的
Inquiry Scan 均符合策略；Page Scan 始终开启。板上实际打开和取消配对窗口后，恢复为
可发现、不可新配对。EIR 回读确认原 AA 和 iAP2 UUID 保留。Bookworm 的 `btmgmt` 在
systemd 的 `/dev/null` 上可能以 0 退出却没有 MGMT 回执，助手在命令执行期间持有空管道并
检查回执。若 BlueZ 预设无限可发现超时，专用共享服务将它改为 180 秒以避免无限可发现状态
跨重启保存；实际可见性靠续期维护。以上不替代 BMW 和手机的双无线冷启动验收。

**换机验证（2026-12-20）**：Zero 3W 原生运行假手机测试，验证加密 ch0 请求和空应答、
退出原因判定、两台手机依次接入及会话通知隔离。用模拟退出事件和模拟蓝牙调用驱动板上实际的
GLib 定时循环，首次主动召回发生在 30.62 秒。S22 AA 18.2 通过 USB 开发服务器连接时，
通知栏没有无线投影的断开操作；停止开发服务器后已有投影仍持续到测试时限，未收到换机请求。
S22/S25 无线投影中手动退出时是否发送该请求，仍待实测。

### BMW MGU-43 实车记录（阶段性）

- 板端在蓝牙 EIR 增加手机侧 CarPlay UUID 后，BMW 添加设备时出现了使用 CarPlay
  的提示。接受时的 `0x1D01` 增加了无线传输组件 24 和 `0x5702/0x5703`；普通蓝牙模式
  的识别声明也有 `0x4E0D`，单看该消息不能判断车机是否已选择无线投影。
- 车机主动打开 RFCOMM。对端用第二个 SYN-ACK 反提完整会话列表时，盒子接受并等
  最终 ACK。`0xAA00` 请求完整证书要用空体；参数 0 存在时 BMW 回复的是 `0xAA06`。
  发出 `0x4E0C`、`0x4E0D`、`0x5702` 后实测获得 `0x5703`，板子自动加入车机网络。
- BMW 没有通过 `0x4301` 交付端点。盒子从 `_airplay._tcp` 发现车机，向车侧接口
  发布 `_carplay-ctrl._tcp`，收到邀请后建立 AirPlay。车机 `/info` 有 2732×794、
  1920×900、1930×716 三个显示描述，后两个没有 `features`。启用了 `AltScreen`，
  S22 首次会话已按双屏建链；这些数据不等于车机实际显示了 AA 画面。
- AirPlay 内的 iAP2 与蓝牙是不同链路。实车隧道的重传超时、ACK 超时、重试次数和
  累积 ACK 参数均为零，按零毫秒超时调度会立即报 `RetransmissionsExceeded`。
  兼容构建保留协商值，零超时且零重试时不启用定时重传。四项全零时普通数据由
  下行载荷捎带确认，协商和重复包的 ACK 独立处理。回归命令：
  `scripts/build-diplay-aarch64.sh --test-link`（在临时副本中应用补丁后跑宿主机测试）。
- 实车对照：收到 916 字节的 `0x1D01` 后先发裸 ACK 再发 `0x1D02`，车机约 56 ms
  后重发 DETECT，暂缓 `0xAA00` 仍然如此。只去掉这一个裸 ACK 后，每轮均收到
  628 字节的 `0xAA01`。四项全零时改用捎带确认，并按 608 字节证书选用 32 字节
  随机挑战，收到 84 字节 `0xAA03` 并发出 `0xAA05`，两次邀请都未再重启握手。
  此时仍在建链约 8 秒后关闭屏幕流。该结果仅证明报文交换，不代表验签或投影成功。
- 蓝牙与 AirPlay 的 `0x4E0C` 必须使用同一个设备 UUID。共享模式把蓝牙引导进程的
  UUID 交给守护进程，车机声明接收时在 `0xAA05` 后发送。实车确认 `ack=22`，
  随后发来 `0x5200` 导航订阅和 `requestUI`；首次持续在线超过 90 秒，车主反馈
  主屏未出图。车机声明接收 `0x5201`、`0x5202` 和 `0x5204`，尚未验证 HUD 渲染。

- 主屏出图：仅回复 `requestUI` 的 RTSP 200 无画面。按照 `/info.modes` 初始化资源状态、
  响应 `requestUI` 并发送 `modesChanged` 后，BMW 确认主屏归手机、音频归车机，
  车主确认中控屏已显示 AA。车机随后可用 `changeModes` 取回主屏。
- 旋钮：BMW 的 HID 描述符把按键第 1 位留空，第 2 位为返回，末字节是有符号 Wheel。
  由相对事件 `keycode=65536` 发送转动步数、按下映射为 `DPAD_CENTER`，车主确认可用。
- 主屏 2732×794：直接将 1920×1080 视频的 AirPlay 配置改成原生显示尺寸仍左右留黑，
  且当场观察到花屏。试验按车机宽高比声明 AA 有效画幅（本车 1920×558），
  只调整 SPS 显示裁剪和 CarPlay 配置，不重新编码图像。FFmpeg 五帧逐像素对照一致。
  实车确认宽屏比例正确，四周留黑的手机侧对照见下文。两者宽高比的差异折算到屏幕上不足 1 像素。
- 板子重启后，临时认证顺序参数已失效；在手工恢复 EIR 之前，已配对的 BMW 和 S22
  已经自动重连，约 61 秒建立 AA 会话。此记录仅覆盖已配对重连。

首配使用了临时 EIR 注册和认证顺序，尚未验收完整断电冷启动。画面边缘、触摸、音频、
仪表和 HUD 仍需实车验收。

#### 2026-12-20：切换主屏原生尺寸后中控黑屏、仪表跳动后回到默认页面

车主确认的前后对照：

| 主屏配置 | 中控屏 | 仪表盘 |
|---|---|---|
| 修改前：1920×1080 编码，有效 1920×558 | 正常出图、比例正确，四周有黑边 | 此轮未单独确认 |
| 修改后：3840×2160@30 编码，目标 2732×794 | 黑屏 | 画面跳动，随后回到 BMW 默认页面 |

**以 1920×558 为中控出图基线。** 两轮均声明 1920×1080 仪表屏；后一次改变的是主屏配置。
本轮中控黑屏与此前四边留黑是不同现象，仪表跳动也不能据此认定为副屏选错。实车测试已暂停。
台架已验证只开主屏时不声明 AA 仪表通道、不建立 CarPlay 第二路屏幕流。
下次上车先用 `AAC_MAIN_ONLY=1` 隔离副屏。当时的共享服务设为开机启动，默认会跟随车机启用副屏。

原生尺寸实验的板端时间线（同一次启动的单调时钟，单位秒）：

| 时间 | 观测 |
|---|---|
| 87.27 | 选择主屏有效画幅 2732×794；`AAC_MAIN_NATIVE=1` 仅本次启动生效。 |
| 89.07–89.27 | 收到 `0x5200`、`requestUI`，BMW 确认主屏归手机。此时 AA 尚未建立。 |
| 90.72–91.72 | 收到导航停订 `0x5203`，转发泵收尾，约 1 秒后在同一会话再次启动。 |
| 93.64–96.02 | S22 建链，声明主屏 3840×2160@30、有效 2732×794，仪表 1920×1080。11 个通道已开，约 2.38 秒后 `PeerClosed`，主屏和仪表均为 0 帧。 |

BMW 已将主屏交给投影端，但该次 AA 会话没有提供可显示的帧，这与中控黑屏相符。
尚无车机侧日志能把仪表跳动和恢复默认页精确对应到停订、媒体流重建或手机断链。

当时版本的程序问题与待查项：

- `airplay::tunnel::run_full` 把导航停订当成整组媒体的结束条件，`carlink::hold_forward`
  随后重启转发泵。此前宽屏轮次中，这个序列多次伴随 `Screen socket was already closed`。
  本轮停订早于 AA 建链，不能归因于手机画面。应在台架验证停订、再订阅均不拆媒体流。
- `carlink::car_cluster` 取第一个非主屏 UUID。BMW 给出两个副屏候选，尚未核实哪一个
  对应仪表；仪表流按 1920×1080 发送，未匹配 1920×900 或 1930×716 的宽高比。
  目标选择和尺寸适配均需核实，不能据此断定仪表跳动的原因。
- 该 AA 会话未收到任何视频帧，BMW 没有收到 4K 视频。手机侧断开原因见下方 S22 实车日志。
  板子在原生尺寸实验前后均有重启，原因未确定。最后一次启动已确认临时参数失效，
  随后正常停止 `aacourier-shared`、同步文件系统并执行 `systemctl poweroff`。

#### 工作室复现：AA 视频配置被拒与车机媒体重建

**已确认 AA 在主屏出帧前拒绝了 4K H.264 组合。** 使用模拟器 AA
17.8.663814、同一份 SDR 构造和 AA 通道应答，去掉 BMW 和 AirPlay 后单独测试：

| 主屏声明 | 仪表 | AA 结果 |
|---|---|---|
| H.264 BP，1920×1080 → 1920×558 | 1920×1080 | 10 秒内 19 帧主屏、3 帧仪表，8 次 ping 应答，正常到时结束 |
| H.264 BP，2560×1440 → 2560×744 | 无 / 1920×1080 | 两轮均拒绝档位 4，0 帧 |
| H.264 BP，3840×2160 → 2732×794 | 无 / 1920×1080 | 两轮均拒绝档位 5，0 帧 |
| H.264 BP，3840×2160 无边距 | 无 | 同样拒绝档位 5，0 帧 |
| H.265，3840×2160，有 / 无边距 | 无 | 进入 HEVC 编码器检查，模拟器上限 512×512，未出帧 |

H.264 失败轮次 ch2 已收到 ChannelOpenRequest、SetupRequest，回复 Config 后没有
StartIndication 和 CODEC_CONFIG。模拟器记录：

```text
GH.CAR.VIDEO: VideoCodecResolutionType 5 (5) is not allowed for the codec type 3 (3).
CAR.VIDEO: No working configuration
CAR.SERVICE: Critical error 2 detail: 13 msg: no working configuration
```

H.265（主屏 `available_type`、`video_codec_type` 均为 7）记录为
`Required size 3840x2160 exceeds encoder max orientation dimensions (512x512)`。
模拟器可独立复现 H.264 配置失败，排除了其对仪表和 SPS 改写的依赖。随后从 S22 取回
实车日志确认同一错误（见下）。原实车版本只请求 `AltScreen`，不能从应答缺少 `Hevc`
推断不支持。

**仪表跳动**：历史日志中有一次仪表在 229.982 秒、主屏在 229.990 秒先后报
`Screen socket was already closed`，此前 228.907 秒转发泵收尾。这来自 1920×558
轮次，说明两路流曾一起中断；未找到指向选错仪表 UUID 的明确错误。4K 轮次的
`0x5203` 早于 AA 建链，是独立的媒体生命周期问题。

当时工作室实验版本与复测入口（当前默认策略见上方“自动选码与断链可发现”）：

- `AAC_MAIN_ONLY=1`：不向车机申请 `AltScreen`；测试时不要手动传 `--cluster-display`。
  自动选屏遇到多个候选时，仅选择唯一标有 `Instrument Cluster` 的显示，否则只投主屏。
- `AAC_MAIN_NATIVE=1`：申请 `Hevc`。只有车机明确启用后，才为超过 1080p 的主屏使用
  H.265@30。BMW 尺寸下若未启用则保持 H.264 1920×558。手机编码器拒绝时尚无会话内
  自动降档；实验开关默认关闭。仪表独立使用 H.264。
- `0x5203` 在媒体会话中只暂停导航，收到重新订阅时请求完整路线；会话关闭事件结束媒体泵。
- HEVC SPS conformance window：x265 合成的 4K 码流对比 FFmpeg `hevc_metadata`
  (`crop_left=554:crop_right=554:crop_top=682:crop_bottom=684`)，码流一致，5 帧
  解码后逐像素符合参考裁剪。catplay 发送侧需要四字节 NAL 起始码，三字节起始码的
  IDR 在归一化前导致实验室会话关闭，归一化后通过。
- `cargo test -p aacourier --test native_screen --test forward`：开发机和 Zero 3W
  原生 ARM64 回环均通过 6 项。实验室车机确认 HEVC 配置 2732×794 和关键帧、无 HEVC
  回退、仅主屏不建立 stream 111、停订后输入和 `requestUI` 仍有效。该测试用合成视频，
  没有验证真实手机编码、BMW 解码或实体屏幕边缘。

实验室车机可用 `LABCAR_MAIN=2732x794 LABCAR_HEVC=1 LABCAR_ALT=1920x900
LABCAR_BIND=127.0.0.1:7100 cargo run --bin labcar-demo` 模拟显示和 HEVC 应答，
转发端使用 `AAC_MAIN_NATIVE=1 AAC_MAIN_ONLY=1` 对照。仅去掉 `LABCAR_HEVC=1`
即可复测降档。使用该接收器观察 `screen` 报告；其默认退出码还要求导航信件闭环。

#### S22 真机对照：4K HEVC 已出帧，AA 自带圆角和留白

- 取回 S22（SM-S9010，Android 16，AA 18.2.664664）保留的**实车**日志：17:09:13.799
  `VideoCodecResolutionType 5 (5) is not allowed for the codec type 3 (3)`，随后
  `No working configuration`，17:09:14.958 `Critical error 2 detail: 13`。确认 AA
  因 4K + H.264 BP 无可用配置而断开，当时没有视频帧可以裁剪。仪表跳动原因仍未确认。
- **工作室**：S22 通过 USB ADB 转发开发版 head unit server 接到开发机上的守护进程和
  实验室车机，模拟 2732×794 主屏、1920×900 副屏，使用 `AAC_MAIN_ONLY=1`
  和 `AAC_MAIN_NATIVE=1`。开启 `LABCAR_HEVC=1` 时，AA 选择 `c2.qti.hevc.encoder`，
  3840×2160 编码（SPS 含 2176 行对齐填充），主屏有效 2732×794。手机发出 367 帧，
  实验室车机收到 367 帧，2 个关键帧、0 个 Annex-B 结构错误，未打开副屏流。
  车机不接受 HEVC 时回到 1920×1080 → 1920×558，手机发出 333 帧。均正常到时结束。
- FFmpeg 抽样对拍：HEVC 11 帧、H.264 10 帧与从解码原图中精确裁出的参考图逐像素一致。
  两档画幅的 AA 桌面均有约 12 px 的上、下、右黑底；左侧为黑色任务栏，首个亮像素
  约在 18 px。地图和卡片有圆角，亮像素边界不等于视频黑边。扩大 AA 排版区域后仍有
  同样的固定间距，因此保留完整 AA 布局及触摸范围，只裁编码留白。仍需实车核实 BMW
  是否接受 HEVC，以及屏幕是否存在额外缩放。此轮不含无线传输和真实 BMW 解码。
