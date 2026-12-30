# Radxa Zero 3W 部署

除非另有说明，以下仓库内命令在仓库根目录执行。

面向带 systemd 的 arm64 Debian（glibc ≥ 2.30）。实测配置为 1 GB Zero 3W、Radxa 官方
Bookworm b1、板载 AIC8800D80 和用于独立有线管理的 RTL8153。按网络拓扑选择服务：

- **单网卡共享模式（DiPlay / BMW）**：`aacourier-shared.service` 从车机取得 Wi-Fi 凭据，
  加入该网络后引导手机。见下文[共享 Wi-Fi 服务](#共享-wi-fi-服务)。
- **独立热点模式**：准备手机侧 AP、DHCP 和车机侧 Wi-Fi，使用 `aacourier.service` 与
  `aacourier-bluetooth.service`。`AA_LINK` 填手机侧地址，`--car-iface` 填车机侧接口。


## 当前基线（2026-12-23）

台架为 S25／S22、Zero 3W 官方 Bookworm b1 与 Windows ChairPlay。板端开机启动共享服务，
两侧分别维护绑定，保留有线管理。以下为当前已经验证的范围：

| 能力 | 结果 |
|---|---|
| 自动建链 | 车机通过蓝牙 iAP2 交付网络，盒子入网后监听 AA。板端重启后 S25 与已运行的 ChairPlay 自动连回，早期固化轮约 41 秒首帧。冷启动断电全链仍待验。 |
| 手机侧重配和换机 | S22/S25 独立绑定且不抢占。S25 单边忘记盒子后，从手机确认数字可重配并恢复 AA，不需要手动打开板端窗口；一次确认后报错，不能保证一次成功。主动退出 AA 后停发媒体，保留 30 秒主动召回宽限；实测手动连回蓝牙后 AA 自动恢复。退出后接收端可能保留最后一帧。 |
| 车机侧重配和回连 | ChairPlay 移除盒子时，已有 Wi-Fi CarPlay 会话可以继续；停止旧会话再重配，板端自动接受，接收端重新完成 AirPlay 配对和验证。蓝牙 iAP2 接入后约 25 秒两路投影恢复。随后保留配对重启 ChairPlay，未手动点连接即恢复双屏。 |
| 主屏 | 优先直转可用的 H.264；宽屏原生路径为 4K HEVC → MPP 硬解 → NV12 显式裁剪 → 2732×794 整帧 x264，默认 3 帧队列。运行时 DMC 下限 780 MHz，退出还原原值。选码自 2026-12-26 起无自动降档、无档位记忆；转码构建对 2732×794 非 HEVC 车机执行 1:1 或转码，转码器不可用即无画面。BMW 临时转码全屏及触摸曾通过，尚未用当前完整基线复验。 |
| 仪表屏与输入 | ChairPlay 两路 H.264 均解码，副屏用 stream 111；AA 副屏档位按车机选择。触摸、旋钮和应用快捷键已验证。仪表地图缩放命令已接入并通过协议测试，地图实际响应及 BMW 行为待验。 |
| 音频与语音 | 台架验证媒体播放、语音助手唤起和麦克风 PCM 上行。ChairPlay 曾收到媒体但无法打开配置的 Windows mixer；重启后用 Windows 默认输出恢复声音。真人识别、双向电话和实车音频仍待验。 |
| 车辆状态和 HUD | 左／右舵进入 AA 建链声明，日夜变化无需重连，已通过协议测试。实车显示待验。导航信件可生成；ChairPlay／BMW 的 HUD 实际渲染未证实，RFCOMM 合成探针未启用。 |

最新双屏加音乐运行约 25 分钟：主屏转码 3894 帧入／3893 帧出，两端未重连，服务无自动重启；
ChairPlay 3 次音频重新缓冲。主屏平均约 2.6 fps，属于日常负载。密闭采样分版本统计：旧版
连续约 31 分 45 秒、峰值 67.5°C；日夜版连续约 25 分 45 秒、峰值 71.1°C。两段不合并为
一次长稳，AltScreen 缩放版运行时密闭采样已结束。

## 双网卡候选：1 GB Zero 3W + RTL8812BU

这套组合尚未上板验证。AACourier 无需视频转码；开发机的 H.264 双屏回环压测在约 63 Mbit/s 下所有视频帧均到达，守护进程峰值内存约
18 MiB（见 [压测记录](../../docs/wireless-protocol.md#821-高码率双屏转发压测2026-12-13)）。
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

在开发机运行 `hardware/cross-aarch64.sh`，把生成的
`target/aarch64-unknown-linux-gnu/release/aacourier` 与 `hardware/radxa-zero-3w/deploy/systemd/` 中的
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
- **BlueZ 兼容性**：配对可发现性通过 `Adapter1.Discoverable` D-Bus 属性维护，不调用
  `btmgmt discov`。部分控制器会拒绝或卡住该 MGMT 命令；D-Bus 设置同时保留有限超时。
- **新设备首次登记**：共享模式 Agent 在远端数字确认后自动接纳手机类别设备和电脑类别车机，
  写入本机控制器命名空间的 `devices.json` 并设为 trusted。车机 EIR／iAP2 UUID 优先于
  设备类别；协议角色仍由后续 AA RFCOMM 或 iAP2 凭据交付确认。已登记设备按原重配限制处理。
- **车机重连候选**：已登记为 `carplay_headunit` 的可信设备即使当前没有公开 iAP2 UUID，
  仍可进入主动 `ConnectProfile` 候选；未登记设备仍要求可识别的车机服务特征。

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
sudo install -m 0755 hardware/radxa-zero-3w/deploy/connectable hardware/radxa-zero-3w/deploy/unblock-onboard-bt hardware/radxa-zero-3w/deploy/reset-onboard-bt /usr/local/libexec/aacourier/
sudo install -Dm 0644 hardware/radxa-zero-3w/deploy/systemd/rsetup-aic8800-reset@ttyS1.service.d/10-aacourier.conf \
  /etc/systemd/system/rsetup-aic8800-reset@ttyS1.service.d/10-aacourier.conf
sudo install -m 0644 hardware/radxa-zero-3w/deploy/systemd/aacourier-connectable.* hardware/radxa-zero-3w/deploy/systemd/aacourier-dhcp.service /etc/systemd/system/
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
sudo install -m 0644 hardware/radxa-zero-3w/deploy/bluez_aa.py hardware/radxa-zero-3w/deploy/bluez_car.py hardware/radxa-zero-3w/deploy/roles.py hardware/radxa-zero-3w/deploy/shared_wifi.py \
  hardware/radxa-zero-3w/deploy/native_dmc.py hardware/radxa-zero-3w/deploy/pair_phone.py /usr/local/libexec/aacourier/
sudo install -m 0755 hardware/radxa-zero-3w/deploy/recover-onboard-bt /usr/local/libexec/aacourier/
sudo install -m 0644 hardware/radxa-zero-3w/deploy/systemd/aacourier-bluetooth.service \
  hardware/radxa-zero-3w/deploy/systemd/aacourier-pair-phone.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now aacourier-bluetooth.service
```

**添加新手机**：管理员或未来的配对按钮只需触发一次
`sudo systemctl start aacourier-pair-phone.service`。在手机上选盒子实际的蓝牙设备名，
确认蓝牙配对和 AA 首次授权。板端只在 120 秒窗口内自动接受第一个数字比较请求；
收到该设备的 `Paired` 事件，或已配对设备在重新确认后收到新的 `Bonded` 事件，才信任并关闭窗口。
窗口不设开机自启；现场用户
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
新的引导。若 WPP 成功但 20 秒内未建立 AA 会话，清除本次手机提示，优先重试同一台手机一次；
仍未成功则回到普通轮询。此策略管理蓝牙凭据交付，不把 Wi-Fi 地址当作蓝牙身份。只读根部署须保留
`/var/lib/bluetooth`。多机状态机测试：`/usr/bin/python3 -B -m unittest discover -s hardware/radxa-zero-3w/deploy`。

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
均越过 8192，见[协议记录 §8.22](../../docs/wireless-protocol.md#822-真机每隔几分钟断开av-确认数2026-12-18)。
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

`hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh` 在独立构建树应用 AirPlay 兼容补丁，处理 DiPlay 的配对顺序、
控制记录长度和整值浮点字段，以及 BMW 的 SETUP 接口标识、副屏缺省字段和 iAP2 全零计时参数。
普通构建与 vendor 源树不变。
把该目录 release 的 `aacourier`、`aac-iap2`、`aac-wpp` 及部署脚本安装到板子。
`hardware/radxa-zero-3w/deploy/shared_wifi.py`、`hardware/radxa-zero-3w/deploy/native_dmc.py` 与蓝牙助手放在同一目录，将 `aacourier-shared.service` 安装到
systemd 并选择启用它，替代热点模式的 `aacourier.service`、`aacourier-bluetooth.service`
及 `aacourier-dhcp.service`。共享接口沿用 `AA_AP_IFACE`，由管理员在切换模式时停止该
接口自启的已保存连接并释放接口。服务拒绝替换仍在使用的其他 Wi-Fi。共享服务需要
NetworkManager 入网权限，台架单元使用系统服务账号 root，运行目录仅服务可读写。

```sh
sudo hardware/radxa-zero-3w/deploy/install-shared.sh target/diplay/aarch64-unknown-linux-gnu/release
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
| `AAC_VIDEO_MODE=auto`（默认） | 依据 `/info` 的宽、高选择容纳画面的最小 AA 档位；车机启用 HEVC 时取原生 4K，否则用 H.264 1920×1080 内按比例适配。**失败不降档**：下次建链重选同一档。 |
| `AAC_VIDEO_MODE=1440p` | 最高 2560×1440；车机不接受 HEVC 时可用档只剩 H.264 1920×1080。 |
| `AAC_VIDEO_MODE=h264` | 不请求 HEVC，主屏最高 1920×1080；车机无报错却静默黑屏时可手动使用。 |
| `AAC_MAIN_ONLY=1` | 不申请第二路屏幕，正常转发导航信件。默认跟随车机；不要与 `--cluster-display` 同用。 |

以 2732×794 为例，车机接受 HEVC 才尝试 3840×2160 → 2732×794；未接受 HEVC 时直达
H.264 1920×1080 → 1920×558；不超过 1920×1080 的常规主屏用 H.264。排版、SPS 裁剪和
触摸映射使用同一个显示方案。`AAC_MAIN_NATIVE=0` 是未设置 `AAC_VIDEO_MODE` 时的旧
兼容开关。

**没有自动降档，也没有档位记忆（2026-12-26 移除）**：主屏 SETUP 应答后手机在首个
关键帧之前断开、HEVC 启动 12 秒还没有关键帧、启动时主屏参数集或推送明确失败时，
会话照常结束，下次建链仍声明同一档位；不再退到更低分辨率，也不再把组合偏好写入
`video-*.json`（该文件自此不再产生，旧文件留在配对目录不影响运行）。代价：手机
编码器给不出所选档位（如 4K HEVC）时将一直没有画面，需用 `AAC_VIDEO_MODE=h264` /
`1440p` 手动限制。手机侧的 12 秒无关键帧超时与停滞看门狗照常拆掉卡死的会话。

`--native-avc` 实验构建执行**1:1 或转码**：2732×794 且未启用 HEVC 的车机只有原生
4K HEVC 一个选项（有效 2732×794），由板端转码成 1:1 的 H.264 交付；`h264` /
`1440p` 手动档对这类屏不再有效，要看信箱画面须部署普通构建。GStreamer 不可用或
转码中途失效时**无画面**：不退信箱档、不重建直通会话，音频与导航信件照常，日志
出现 `[native] GStreamer 不可用…` 或 `[native] stopped: …`。普通构建不变：非 HEVC
宽屏车机仍只有 H.264 1920×1080 一档（它没有转码能力，台架零转码基线也依赖这条），
BMW 上车应部署转码构建。

**蓝牙**：手机首个主屏关键帧、车机 AirPlay 内 iAP2 认证完成分别建立 `aa-online`、
`car-online`，存放在 `/run/aacourier-shared/`。共享助手每秒核对存活的子进程 PID；
任一端未就绪时续期 15 秒的经典蓝牙可发现状态，两端在线时隐藏。控制器仍保持 Page Scan，
已配对设备可重连。BlueZ 的连接标志、Wi-Fi、TCP 和 `aa-ready` 握手事件都不能代替投影状态。
共享服务还会检查并补齐 CarPlay 手机侧 EIR UUID，保留已有蓝牙服务。

**单边忘记后重配**：共享模式下，任一端未就绪时自动开放已登记设备的重配入口；从手机
或车机选择盒子并确认数字即可，无需在板上开启窗口。盒子核对本控制器的角色记录和 BlueZ
当前绑定，只接受已配对、受信任、未阻止且该侧离线的设备；一次只处理一台，最多等待
120 秒。重配中的同一设备重新进入无线引导后，正常的会话状态与自动召回接手。盒子不删除
其他绑定，也不会仅因普通断线主动重配。没有数字比较的 Just Works 重配与车机单边删除
AirPlay 配对的恢复不由此流程处理；BMW 真机仍待验收。

**添加新设备**仍运行 `sudo systemctl start aacourier-pair-phone.service`，按实际蓝牙名称
选择盒子并在对端确认。首配窗口独占蓝牙可见性，最多 120 秒；关闭后恢复上述会话策略。
`bluetoothctl show` 中 `Discoverable` 是可发现，`Pairable` 是允许发起配对；是否接受请求
由当前配对代理按上述条件决定。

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
  `hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --test-link`（在临时副本中应用补丁后跑宿主机测试）。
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

#### 实车复测：主屏出图后约 40–50 秒退出

车主看到 AA 主屏正常显示、四周留黑，投屏约半分钟到一分钟后退出。BMW 本轮初始
SETUP 启用了 `AltScreen`，没有启用 HEVC；两个副屏候选无法唯一识别，实际只转发主屏。
板端确认主屏用 H.264 1920×1080，SPS 显示窗口为 1920×558；车机主屏报告 2732×794。
此前台架确认 AA UI 自带黑底和圆角，本轮未测量黑框宽度，不能排除车机显示区域另有留边。

| 车机会话（上电后单调时间） | 结果 |
|---|---|
| 33.47 → 79.07 秒 | CarPlay 会话在 45.60 秒后关闭；AA 未掉线，随后仍有视频帧。 |
| 89.92 → 138.06 秒 | CarPlay 重连后 48.14 秒再次关闭；仍是同一 AA 会话。 |
| 148.76 秒起 | 再次接上车机，AA 连续收到画面至日志末尾，第三次 CarPlay 至少在线 59 秒。 |

前两次退出对应 CarPlay 侧会话关闭，板端未记录同时发生的 Wi-Fi 断开。旧日志只记录
“车机端会话关闭”，未保留底层原因，不能区分控制连接、事件、保活、计时或媒体流先关。
诊断版在同一轮记录 AirPlay 返回的关闭原因，并在解析成会话特性之前记录初始 SETUP 请求和
响应的能力字段（含原始特性字符串），以及 `/info` 的 `hevcInfo` 和其他能力字段。日志不转储
完整报文，选码策略仍以会话明确启用 HEVC 为准。用 `journalctl -b -u aacourier-shared
-o short-monotonic` 查 `[carplay] HEVC` 和 `车机会话结束`。

#### 诊断版实车复测：HEVC 回包、触摸偏移与退出顺序

初始 SETUP 的原始 `features` 为 `["altScreen", "hevc"]`，BMW 原始
`enabledFeatures` 为 `["altScreen"]`，`/info` 无 `hevcInfo`。本轮 H.264
回退符合协商结果；在本轮记录的字段中未见其他 HEVC 启用标记。
主屏仍是 1920×1080 编码、1920×558 显示窗口。车主观察到四边留黑且画面与触摸位置
有偏移；同一车机用其他盒子跑 AA、用 iPhone 原生 CarPlay 均正常。

车主确认投屏先自行退出，看到退出后才手动断电。断电前最后一条心跳在上电后
94.15 秒，距 CarPlay 建链 64.83 秒，AA 仍在收到视频帧。该次启动的日志没有记录
退出瞬间的 AirPlay 关闭原因；后续开机是手动断电后的结果，不能用于解释退出。

H.264 台架复核（主屏 2732×794）：S22 留存视频抽样 10 帧经 SPS 裁剪后的解码结果，
和原图裁出 `1920×558+0+260` 的参考像素完全一致。稳定画面上、右、下各约 12 px
黑底，左侧为 AA 任务栏。模拟器 AA 17.8 同配置复现了相同边界。只移除
`ui_config.margins`、保留 `width_margin` / `height_margin` 时，AA 改在整个
1920×1080 画布上排版；沿用原 SPS 窗口会把顶部状态和底部控件一起切掉。
因此不能靠删除 UI 边距或整体放大消除这圈黑底。车主目测实车黑边远大于
源帧细边；没有像素测量，以下两种几何假设不能靠目测区分。若按整个 1920×1080 编码画布等比放进 2732×794，
窗口约 1412×794，其中 558 行有效区缩到约 410 px，剩余约 384 px 是上下填充，
同时左右各留约 660 px。该结果可用同一条 H.264 流禁用解码裁剪后在台架复现；
若 BMW 直接居中显示 1920×558（1:1、不放大），则左右各留 406 px、上下各留
118 px；这是不同的几何结果。正常应用裁剪并等比放大则画面接近铺满。BMW 实际采用
哪种显示区域、触摸是否按同一区域映射，仍待用实车画面的边界确认。

#### 主屏复核：编码画布、SPS 窗口与 CarPlay 配置头

复核使用临时构建副本和回环 labcar，在**接收端**读取配置头并拼接收到的参数集与视频帧。
S22 台架留存的 H.264 经转发后，收到 333 帧（两个 IDR），按 SPS 解码后逐帧与原视频的
`crop=1920:558:0:260` 对照，333 帧全部一致。配置头偏移 16/20 为 1920×558，
40/44 为 0×0。这里验证的是台架回放，不能推出 BMW 最终采用的显示矩形。
另在 AA 17.8 模拟器按 1920×558 有效区注入 `tap 46,514`，成功点击左下角按钮，
地图全屏变为分屏。该测试绕过车机 HID，仅验证手机侧这个点无需加 260 行编码偏移。

- [CP Bridge 的编码尺寸](https://github.com/hatak30/cp-bridge/blob/main/app/src/main/java/dev/hatak/carplayprobe/CpEngineSession.kt#L116-L125)
  按比例限制在 1920×1080。它先[解码并缩放有效区](https://github.com/hatak30/cp-bridge/blob/main/app/src/main/java/dev/hatak/carplayprobe/AaVideoView.kt#L46-L56)，
  再编码宽屏；[配置头](https://github.com/hatak30/cp-bridge/blob/main/app/src/main/oss32/carplay/cp_screen.c#L151-L161)
  两处都填 `/info` 屏幕宽高。已知实车为 iDrive 6，非 MGU-43。不能据此认定只填第二处就能指定目标矩形。
- [UxPlay](https://github.com/FDH2/UxPlay/blob/master/lib/raop_rtp_mirror.c#L568-L616)
  把偏移 40/44 解释为重复的源尺寸，这是普通 AirPlay 镜像的观测。catplay 接收端只读取
  16/20；`/info.displays[].viewAreas` 又是另一项，BMW 以前四条主屏跟踪均为 `None`。
- 标尺图：有效区为绿框网格，编码填充改成红色，仅标出本应被 SPS 隐藏的像素。以
  1920×1080 输入、1920×558 SPS 窗口分别试两组头字段为 `1920×558 / 0`、
  `1920×558 / 1920×558`、`1920×558 / 2732×794`、`2732×794 / 0`、
  `2732×794 / 2732×794`，车侧还原 H.264 一致。另用直接编码的 1920×558、
  2732×794 各试两种头（第二组清零或两组同填车机尺寸），均收到 IDR。
  不应用 SPS 时三类宏块画布分别为 1920×1088、1920×560、2736×800。
  仅第一类有红色填充；无红色但绿框缩小仍可能是车机按编码尺寸分配区域后再应用裁剪。

实车判别优先比较同一配置头、同一有效尺寸下的带填充和直接编码两张图，再单独改变头字段；
原生宽度图放最后。用预编码图即可，板端不需要实时转码。记录显示矩形、HID 和屏幕归属，
不据目测直接修坐标。另查蓝牙：旧日志两次退出前 BMW 在已有 CarPlay 会话时又发起了
RFCOMM，分别距关闭 25.44、24.46 秒。共享模式的蓝牙助手会再次通告 `0x4300`，但
同网络凭据不会重新激活网卡；此为时序相关，未证明触发退出。应把屏幕归属变化、
补关键帧的来源、重复邀请、AirPlay 关闭分别记录。

#### 工作室复测：车机重复邀请与手机显示重配

- 保留首次和重复蓝牙引导的 `0x4300`。RFCOMM 接入本身不算 CarPlay Control 邀请。
  首次邀请之后，在线期间仍消费同一 IP、同一接收器标识的 `/ctrl-int/1/connect`，
  只记最新时间，不拆投影。旧会话自行结束后，仅紧随其后的一次重试可使用该邀请，
  重新发现时须仍为同一个已配对身份、相同 IP，且邀请不足 40 秒；端口从新发现结果取，
  仍执行配对验证。能力轮测不复用邀请。BMW 是否会在约 25 秒窗口内发来重复邀请尚未实证，
  看“同一车机重复邀请”和“沿用同一车机近期重复邀请”两条日志；本改动针对断后等邀请。
- 手机 `Reconfigure` 时在关闭 TCP 前发布 `aa-reconfigure`。仅对已关联 WPP、握手令牌和
  监听端点的原手机加速，旧 TCP 结束后留 2 秒自行连入，再按现有授权和配对窗口规则召回。
  HFP 请求失败（非已连接/进行中）后再尝试一次普通 Connect；手机抢先连入则取消。
  显式换机沿用 30 秒宽限。双方同时在线时不主动召回。
- Zero 3W 板端：回环 TCP 验证邀请标识过滤，假手机先连、实验室宽屏车机晚到，
  旧握手产生重配通知，假手机第二次连入后同一车机会话出画。BlueZ 召回时序为模拟总线测试，
  仍需 S22 验证免提服务唤醒和无线 AA 自动连入。

#### 2026-12-21：HEVC 与仪表能力协商（开发机回环）

BMW 七次 `SETUP /setup` 都是 `features=[altScreen, hevc]`，仅返回 `altScreen`。
后续单独请求 `hevc` 也未启用，见下方实车轮测。单纯延迟打开仪表不会改变初次请求。

以下是 **catplay 实现行为**，不能代替 BMW 或苹果规范：

- 临时源码副本用 labcar 模拟允许/拒绝 HEVC，各跑六组：仅 `hevc`、与 `altScreen`
  两种排列、加 `h.264Level5.1`、加 `viewAreas` 与 `h.264Level5.1` 和 `altScreen`、
  加 `sessionManagement`。12 次结果均符合 labcar 的独立筛选规则。即使 `/info` 无
  `hevcInfo`，也可收到明确启用 `hevc` 的回包。`common/features.rs` 将位 42 标为
  非 CarPlay 镜像标志；不能用它代替 `enabledFeatures`。
- 在初次成功后、`/info` 前，复制首请求追加 `altScreen` 并设 `updateSessionRequest=true`，
  两种车机均返回 `BadRequest`。让测试接收端额外回显 `sessionManagement` 仍相同；
  仅回显不代表实现该扩展。`carplay_rx/sink/receiver.rs` 的 `respond_setup` 此时已按
  `streams` 解析。没有证据表明该字段用于追加功能。
- 初次同时启用两项后，`SETUP /` 可分次建流。S22 样本回环：110 主屏 HEVC
  2732×794 建一次，111 仪表 H.264 1920×1080 单独拆建两次，分别收到 3/2 个关键帧，
  两路 Annex-B 错误均为零。这里验证配置与收帧，不验证物理解码器数量和画面渲染。

#### 下一次实车：一次性视频能力对照

**无需电脑的持久任务**：共享模式以每台蓝牙车机独立的 `pairing-mdns-<profile>` 文件
为起点。在其旁新建同名加 `.survey` 的私有目录（0700），放入空文件 `video-survey.once`。
启动时只读已配对身份。实验室开机或连接别的共享车机不会消费这个目录的任务。显式端点
模式共用 `pairing` 文件，勿用它区分多车。每次完成一组或遇到连接错误，原子替换该目录的
`video-survey.jsonl` 并同步文件和目录；子进程重启或断电后从未完成的组继续。全部尝试
结束后标记改名为 `video-survey.done`，不再自动启动。重做前先归档旧目录，勿复用旧报告。

可选 `cards.bin`：将编号 1–7 烧录在格图上，每段 120 帧、30 fps、2732×794，依次为
x264 3/32/33/50 片、MPP Baseline/Main/High 各 50 片。`hardware/radxa-zero-3w/scripts/slice-cards.py` 加
`--numbered` 生成前四段和带编号输入，后面三段用 `bench-fullscreen.py` 分别处理
`input-5.h264` 至 `input-7.h264`（参数同下文 MPP 三档）。以 `1.h264` 至 `7.h264` 存放，
运行 `python3 hardware/radxa-zero-3w/scripts/pack-survey-cards.py <目录>` 生成并复制到任务目录。最后一组
`alt-only` 握手成功且主屏尺寸匹配才会播放，最长等 45 秒。格图实际显示由乘员或停车时
录像核对；`cards.frames` 只代表送入屏幕流的帧数。用 `AAC_TEST_SURVEY_CARDS=<绝对路径>`
运行 `cargo test -p aacourier --test video_survey` 可在开发机回归中途重启、收齐 840 帧及恢复投影。

临时实验仍可在共享服务启动后、连车前 `sudo touch /run/aacourier-shared/video-survey.once`，
仅当没有持久任务时使用。此模式不播格图，结果随服务重启丢失。每组重新发现、等待邀请、
验证已配对车机，完成初始 SETUP 和 `/info`，无媒体时运行最多 3 秒 iAP2 握手，组间隔
2 秒。期间车机可能多次进出 CarPlay。以下均为独立会话：

| 组名 | 按发送顺序申请的功能（H=hevc，A=altScreen，L=h.264Level5.1，V=viewAreas） |
|---|---|
| hevc-only | H |
| dual / reverse | A H / H A |
| level-only / level-hevc / level-dual | L / L H / L A H |
| views / views-dual | V H / V L A H |
| management | sessionManagement H |
| combined | uiContext V cornerMasks focusTransfer L A H sessionManagement |
| alt-only | A |

单轮连接上限 18 秒，连接失败重试同组一次，再失败记录后继续下一组；车机改变或报告写入失败
则退出对照，转入正常连车流程。实验不覆盖车机档案和视频偏好。记录实际启用的特性、`hevcInfo`、
显示数量、尺寸、视区、缩放、帧率及 iAP2 认证状态。取回任务目录里的
`video-survey.jsonl`，也可从对应启动的 `journalctl -b -u aacourier-shared -o cat` 提取。
在开发机运行 `python3 hardware/radxa-zero-3w/scripts/video-survey-report.py < video-survey.jsonl`；完成 11 组
才是完整对照。结合 `[carplay] HEVC` 原始字段核对，失败不是拒绝，`enabled` 不是解码实测。

持久任务结束后首次连接优先复用本次明确接受 HEVC 的简单组合（仅 H/A/L，优先同时启用
仪表），仍以新会话实际回包为准。其余情况及后续重连按常规配置。若均未启用，检查视区和格图。

**MGU-43 实车复测**：11 组中 8 组有 SETUP 应答；`level-hevc`、`views`、
`management` 两次均等邀请超时，未发出申请。收到的应答均未启用 HEVC 或 H.264
Level 5.1。`views-dual` 启用 viewAreas、altScreen；`combined` 还启用 uiContext、
focusTransfer。视区模式主屏为 2736×800，有效区 `(0,0,2736,798)`；未证实能缩放。
8 组均未记录 iAP2 认证完成（前七组仅观察 3 秒）。最后一组虽推送 840 帧、跳过 0 帧，
现场确认没有显示格图，不能据此判断切片兼容性。

恢复原先发送 0x4300 的蓝牙助手后，常规会话完成认证；由于同时结束了短会话轮测，
尚不能单独归因于通告。S22 从 800×480 重配后需手动重连，1920×558 四周黑边，
旋钮正常、触摸漂移。短信朗读期间车内无声，不同时间窗口分别看到 ch4 数据和约 18 秒 ch5 数据，
仅靠接收计数不能确认 PCM 内容或车侧播放。

现场确认切回的是 BMW 原生桌面。该次车机再次发起蓝牙 iAP2 RFCOMM（启动后 1371.13 秒），
1373.03 秒收到车机网络凭据，1395.80 秒 RTSP 通道关闭，间隔 24.67 秒（从 RFCOMM 起算）。
AA 会话持续，1433.79 秒恢复 requestUI / modesChanged。桌面切换时刻未单独打点，
尚不能确定它是否触发了重复建联。
复测 HOME 后，蓝牙 A2DP 配置三次报 Bad State（对端未定位），1504.94 秒车机发起
RFCOMM，随后断开；1516.07 秒再次接入，1518.08 秒再次收到网络凭据，1540.78 秒 RTSP
关闭（24.71 秒）。另一次 1620.17 → 1644.78 秒（24.61 秒）。AA 仍在线。

**MGU-43 音频对照**：临时进程直接在 CarPlay 音频泵注入 440 Hz 主流、880 Hz 辅流，
各 6 秒交替两轮。初始 screen=Controller、audio=Accessory；中途将主音频归属通告为
Controller，仍无声。开发板 WLAN 出站统计观察到与两段音调交替对应的两路 UDP，
不证明车机已收包解码。音量旋钮曾短暂有响应，重连后未复现。S22 恢复后 ch4 累计
527 个事件、ch5 为零；双方在线且本地 audio=Controller 时再播 24 秒，写入主流
1,152,000、辅流 576,000 个样本，无溢出，现场转动旋钮未显示音量条。
车机设备模式一度仅剩 CarPlay，用户反馈原生 iPhone 各项均勾选。板端有 HFP AG 和
A2DP Source 服务，不能据此判断车机已启用，尚未定位无声原因。

**另一手机播放音乐的对照**：BMW 显示开发板 CarPlay，同时另一部手机作为多媒体音源，
电话和音频勾选，音乐正常。首轮 24 秒测试初始 `audio=Accessory`，第 12 秒开发板发送
`modesChanged`，本地状态变为 `Controller`。重播时四段均为 `Controller`，没有再次
申请切换；现场确认重播期间原音乐无可察觉变化，未听到测试音。这个观察仅对应重播，
不能反推首轮切换瞬间的听感。**本地资源状态与通告成功均不等同于宝马已切换音源**；
WLAN 出站统计也不能证明对端接收、解码或混音。后续应核对资源请求与状态通告的区别，
并独立检查音频建流、格式与播放时序。未做本次冷启动验收。

复测时用 `AAC_AUDIO_TRACE=1` 记录 `/info` 音频格式、延迟、初始归属、车机资源请求、
本地归属通告与两路写环计数（区分未就绪和溢出）。不记录 PCM。实验室 `audio_replay`
按主、辅两路分别读取解码环，验证峰值为 9000、12000；这只验证实验室接收端。

**工作室音频候选版**：分别匹配 `/info` 中 MainAudio/Media 和 AltAudio/Default 的
`audioOutputFormats`，优先使用 AA 对应的 48 kHz 16 位 PCM 声道数；若只列出另一种
48 kHz PCM，单声道复制成左右声道、双声道取均值。未声明可用的 48 kHz PCM 时仍沿用
原配置。不做采样率转换；AA ch4 声明 16/48 kHz，复测需结合 START 配置索引与每秒样本数。

ch5 非静音 PCM 到达时，若车机持有主音频且允许 NiceToHave 借用，发送临时借用状态；
750 ms 未收到非静音媒体后归还。车机中途收回时不在同一连续片段内反复借用；ch4 不触发。
车机返回拒绝状态码时该会话停止尝试借用。实验室车机观察到两次归属更新；是否能在
MGU-43 上实际切换音源、暂停后恢复原音源，仍待实车确认。

能力测试造成的主动断开不计入稳定性样本；常规投屏恢复后再检查重复蓝牙引导、音频、
HUD、仪表、换机与左下蓝线。

#### 2026-12-21：BMW MGU-43 显示标尺与触点实测

同一条 CarPlay 屏幕流，预编码 H.264 标尺，绿框内左上靶点为宽、高的 10%。
车主逐张点击，确认**仅 7 号铺满**。下表头字段依次为字节偏移 16/20、40/44，
`小`=1920×558、`大`=2732×794、`0`=未填。SPS 裁剪的输入为 1920×1080。

| 编号 | 视频 | 头字段 | 实车左上触点 |
|---|---|---|---|
| 1 | SPS 裁至小 | 小 / 0 | 624,177 |
| 2 | SPS 裁至小 | 小 / 小 | 613,181 |
| 3 | SPS 裁至小 | 大 / 0 | 579,172 |
| 4 | SPS 裁至小 | 大 / 大 | 625,201 |
| 5 | 直接编码小 | 大 / 大 | 594,185 |
| 6 | SPS 裁至小 | 小 / 大 | 571,190 |
| 7 | 直接编码大 | 大 / 大 | 268,78 |
| 8 | 直接编码小 | 小 / 0 | 600,187 |

小画面触点均值 (601,185)，接近 1:1 居中预期 (598,174)；铺满预期 (273,79)。
5 与 7 只改变实际视频尺寸，4 与 5 改变是否有大幅 SPS 裁剪。可排除单改这两组头字段
即可铺满的方案；不是 AA 的 12 px 黑底。真实 AA 照片也符合居中。结论限于本次会话。

本次启动 75.45 秒建立第一条 CarPlay，86.65 秒 BMW 再次发起 RFCOMM，112.78 秒
报 `RTSP stream has disconnected: Channel was closed`，AA 连续。135.84 秒重新建立，
持续 224 秒以上至人工换版；车主反馈当时投屏正常。RTSP 关闭并不直接证明车机主动退出。

**同次实车，临时转码对照（不是当前默认部署）**：AA 仍排版 1920×558，接收 1920×1080
H.264，MPP 解码后显式裁上 260、下 262，输出 2732×794 H.264，配置头两组都填原生尺寸。
单在 `mppvideodec` 指定 `crop-rectangle` 和输出宽高会把红色填充也缩进画面，故采用
`videocrop`。板上 `mpph264enc` 输出每帧 50 个 slice，车上全宽但下部花屏，旋钮改变选中
状态也会影响局部。改用 `videoscale` + x264 ultrafast（3 个 slice）后车主确认地图画面正常，
自动重连后车主确认触摸对位，左下按钮两次实测 HID (68,754)、(61,740)。左下竖亮条
在原先未转码时就已存在，切换 AA 页面仍在；旧照片中该细线位于居中 AA 画面之外。
车主切回 BMW 原生界面后同一位置无蓝线。对比 S22 台架有效区 333 帧和本次重连前后
各 40 帧，左下半幅最左 16 列均未检出蓝线。现象与投影界面相关，尚不能区分车机的
投影窗口合成、焦点提示或显示参数。
该改动同时更换缩放和编码实现，不能断言 BMW 有固定的 slice 数上限。
抽取实时输出 40 帧，FFmpeg 解出 2732×794，最左 16 列 RGB 各分量最大值不超过 5。
软件版解码后队列有意丢旧帧，启动/动态画面有丢帧，板上温度曾到 84.4°C，仍需评估性能。

软件版 1398.28 秒建立车机会话，1495.73 秒车机再次发起 RFCOMM，1520.68 秒
屏幕流已关闭（间隔 24.96 秒），1536.14 秒自动重连，手机会话连续。蓝牙引导与断开
间隔的重复性进一步得到验证，但无法单凭时间线证明因果。本次为在线时抑制重复 `0x4300`
准备的临时对照窗口内没有再次发生 RFCOMM，未验证该假设。恢复原蓝牙程序后，切回原生界面时又见
1877.62 秒 RFCOMM、1902.66 秒 RTSP 关闭（25.04 秒）。

已撤回的候选修正：首连和重连均看蓝牙 `0x1D01` 参数 6、7。只声明接收 `0x4E0D`、未声明
接收 `0x4300` 或发送 `0x4301` 的车机，在 UUID、状态及 Wi-Fi 交换后跳过 `0x4300`，
继续监听端点。DiPlay 实抓同时声明这三条消息，仍发 `0x4300`；未声明任何状态类型的
配件沿用原行为。此方案的实车轮测未确认认证完成，当前恢复凭据交付后发送 `0x4300`。
旧日志“已向 NetworkManager 提交车机网络连接”在复用已有连接时也打印，不能据此断言
Wi-Fi 重新激活；现按是否实际提交分别记录。

**Zero 3W 实时回放**：S22 333 帧，逐 AU 设 PTS、按 30 fps 输入，硬解后队列最多两帧，
满时丢旧帧。下表 CPU 以一个核为 100%，延迟为输入到编码输出，不含网络与车机。

| 2732×794 输出 | 帧数 | CPU | 延迟中位数 / P95 (ms) |
|---|---:|---:|---:|
| MPP 硬编 | 333 | 37% | 30 / 39 |
| 双线性 + x264 | 212 | 228% | 109 / 124 |
| 最近邻 + x264 | 251 | 232% | 99 / 117 |
| RGA 先放大再裁 + x264 | 234 | 248% | 124 / 141 |

按输出 PTS 对回源帧，FFmpeg 解码并缩到 172×50 比对灰度，各组平均绝对误差均小于
1/255。无时间戳的文件直读曾输出大批灰帧，已排除该组数据。这是约 11 秒的短测，
不能推断热稳态。MPP 每帧 50 个 slice 与上游 `hal_h264e_vepu541.c` 中 VEPU540
宽度超过 1920 时强制每宏块行一个 slice 一致；台架解码通过不能证明实车兼容。

**软件编码优化**：单帧队列、最近邻、x264 `pass=quant quantizer=23`、4 线程切片。
短测 333/333，CPU 215%，中位/P95 为 29/48 ms，平均 5.17 Mbit/s，最繁忙一秒
11.61 Mbit/s（固定量化不保证码率上限）。从 66.3°C 开始循环，82 秒触及脚本的
83°C 停止线，2337/2461 帧，CPU 209%，中位/P95 为 29/76 ms。紧接着热机短测仅
226/333 帧。该配置为每帧 4 个 slice，实车验证过的是 3 个；尚未用于默认转发。

在有 Rockchip GStreamer 插件、x264 和 Python GI 的板上复现（此处参数只适用于
上述 1920×1080 单 slice 样本；输出文件须不存在）：

```sh
timeout 140 python3 hardware/radxa-zero-3w/scripts/bench-fullscreen.py raw.video fast.h264 --profile fast \
  --crop 260 262 --size 2732 794 --repeat 10
```

`baseline` 和 `mpp` 分别复测双线性软件编码和硬编。`fast.ids` 每个数字为对应
输出帧的零基输入序号，循环时取模源帧数。用 FFmpeg 解码后按该序号与原片有效区
对照，不能仅凭输出计数判定画面正确。测试不含无线投影和音频负载。

#### 2026-12-21：RK3566 硬编码分片实验

原版 MPP 输出（2732×794、Baseline、每帧 50 片）经 `VideoPump` → AirPlay → labcar，
333 帧、17 个 IDR，剥离配置后的 15,790,632 字节逐字节相同。该样本未见桥接截断。

用板载版本 `rockchip-linux/mpp@48962a107a5a1e341e530a701ecd93872893d184` 构建
临时库，仅在回放子进程加载。`hal_h264e_vepu541.c` 的 VEPU540 分支每片默认 171 个
宏块（一行）。动态格图 120 帧对照组与系统库解码像素一致。改 `sli_splt_cnum_m1`
为每片宏块数减一，分别试 342、268、256、180（25、32、34、48 片），每组均产出
120 帧，但 FFmpeg 严格解码均失败。两行一片时首帧错误集中在奇数行、第 120 个宏块
附近（横向约 1920 像素）。开启 `sli_crs_en` 或换 Main/CABAC 也未解决两行一片问题。
切换 VEPU2 在 2732×794 和 1920×558 试验中均出现无 VCL 输出和内核编码器复位，
未作为备选。以上结果说明直接减少分片不可用，不能据此认定 BMW 有 32 片限制。

实车用同一动态格图对照。开发机运行 `python3 hardware/radxa-zero-3w/scripts/slice-cards.py cards`，
得到 `grid.h264`（板端输入）与 3、32、33、50 片的四段 x264 视频；四段 SPS/PPS
相同。将输入复制到板上，在同一目录用系统 MPP 生成另外三段：

```sh
for p in baseline main high; do
  timeout 15 python3 hardware/radxa-zero-3w/scripts/bench-fullscreen.py grid.h264 "mpp-$p.h264" \
    --profile mpp --mpp-profile "$p" --crop 260 262 --size 2732 794
done
```

七段均已用 `ffmpeg -v error -xerror -i <文件> -f null -` 验证，硬编三段均为
120/120 帧、每帧 50 片。先比较 x264 的 3 和 50 片；若仅后者异常，再比较 32、33。
若两者均正常，重点对比 MPP Baseline 与 Main/High。每段从配置和 IDR 开始，
保持车机配置尺寸相同，观察下半屏格线及移动色块。板上仅存放样本，服务不自动回放。

**MGU-43 编号格图实测**：临时转发进程在 iAP2 认证、requestUI 和 modesChanged 确认后，
在同一会话中两轮各推送 840 帧、跳过 0 帧。现场观察 1、2（x264 3、32 片）正常，
单独交替重播 1、2 也均正常。3（x264 33 片）仅底部异常，4–7（x264 50 片、MPP Baseline/Main/High 50 片）
均接近半屏异常。逐帧解析每段 120 帧的 `first_mb_in_slice`，每行 171 个宏块：
3 的第 33 片始于 y=768，余 26 行；4–7 均始于 y=512，余 282 行（35.5%）。
这些是码流预测边界，现场未逐像素测量。强烈支持这条 CarPlay 路径在 32 片处有兼容性限制，
尚不能定位到具体解码器或断定其内部丢片机制。

#### 2026-12-21：方向 C，4K HEVC 原生裁剪 → H.264（Zero 3W）

S22 实录 367 帧，HEVC Main 3840×2160，每帧 4 片（365 帧 TRAIL_R、2 帧 IDR），按首片标志重组，
以 30 fps 定速回放约 12.2 秒。板上同时维持现有无线投影。以下 CPU 为台架进程单核百分比，
峰温每秒采样，连续短测起始温度不同。延迟从 appsrc 送入到输出，不含网络、车机或持久写盘等待。

| 路径 | 帧数 | CPU | 采样峰温 | 中位 / P95 ms | H.264 片/帧 |
|---|---:|---:|---:|---:|---:|
| MPP 硬解 | 367/367 | 15.5% | 71.7°C | 15.5 / 21.0 | — |
| 硬解 + 显式裁剪 | 367/367 | 29.9% | 72.2°C | 17.5 / 24.4 | — |
| 再用 MPP 编码 | 367/367 | 38.2% | 74.4°C | 31.5 / 39.8 | 50 |
| 再用 x264 编码 | 367/367 | 185.9% | 81.7°C | 32.3 / 48.9 | 4 |
| 双路编码，未计拼接 | 367/367 | 114.9% | 78.8°C | 38.4 / 40.9 | 50 + 2 |
| 双路 + 在线拼接 | 367/367 | 128.7% | 80.6°C | 42.5 / 88.0 | 32 |
| 双路 + 在线拼接复跑 | 367/367 | 126.0% | 80.6°C | 41.9 / 71.1 | 32 |

`mppvideodec` 单设 `crop-rectangle` 仍输出 3840×2160；另设 width/height 虽得到 2732×794
DMA-BUF，但第 101 帧仍见大幅填充。采用 NV12 `videocrop`（左/右 554，上 682，下 684），
367 帧逐帧 SHA-256 与 FFmpeg 独立软解裁剪参考完全一致；此路径裁后不是 DMA-BUF。
MPP 在 `setup_vepu541_split` 后仍对 VEPU540 宽度 >1920 强制逐行分片，换输入编码不改变此行为。

MPP、x264、混合成品分别约 9.95、3.73、8.00 Mbit/s，均严格解码至 2732×794 共 367 帧。
`--inline` 每路按 PTS 归一化后配对，输出上 30 + 下 2 片；两次均 29.96 fps，最大延迟
148.8 / 109.2 ms，输出与离线拼接逐字节相同。以两路各自解码再拼图为参考，合成码流解码
全图 PSNR 均值/最差帧 64.14/50.81 dB，接缝上下各 16 行为 52.71/38.69 dB，仍有差异。
这是实录定速台架，不是守护进程实时转发；长时温控、动态画面及 BMW 解码未验收。

复现（板上两个脚本同目录，输入只适用于上述无 B 帧的 AA 实录，每次用新路径）：

```sh
python3 bench-fullscreen.py s22.hevc decode.ids --native --profile decode
python3 bench-fullscreen.py s22.hevc crop.ids --native --profile crop
python3 bench-fullscreen.py s22.hevc mpp.h264 --native --profile mpp
python3 bench-fullscreen.py s22.hevc fast.h264 --native --profile fast
python3 bench-hybrid.py encode s22.hevc trial --native --inline
ffmpeg -v error -xerror -i trial/mix.h264 -f null -
```

#### 2026-12-22：散热器对照与 ChairPlay 实时混合转码

同一 S22 实录循环定速送入，目标 9000 帧，82°C 停送并排空。CPU 为台架单核占比。

| 条件 | 秒 / 帧 | 起温 → 峰温 °C | CPU | 中位 / P95 / 最大 ms |
|---|---:|---:|---:|---:|
| 前一日热机，并行无线直通 | 36.78 / 1102 | 72.2 → 82.8 | 128.4% | 42.6 / 66.8 / 114.2 |
| 安装散热器后，冷机无投影 | 300.08 / 9000 | 38.9 → 55.0 | 119.9% | 40.4 / 62.9 / 193.1 |
| 安装散热器后，并行 S25 无线直通和媒体 | 300.11 / 9000 | 50.0 → 63.3 | 131.1% | 44.2 / 74.8 / 482.7 |

三轮已送帧全部严格解码，每帧 32 片。后两轮 30 fps，采样未见 CPU cooling 状态升高。
起温和背景负载不同，不能直接相减估算散热器收益。并行轮的尾延迟仍高，5 分钟未证明热稳态。

另用临时构建将 S25 无线 AA 实时 3840×2160 HEVC 送入板上独立 GStreamer/Python 进程，
沿用上述裁剪和拼接，按源 PTS 交回 AirPlay。ChairPlay 只接受 AVC，窗口与接收端截图均为
2732×794 H.264，地图和音乐布局切换可见，媒体 RTP 在接收。重建时对已配对的 S25 单独
重连蓝牙后恢复。ChairPlay 状态接口仍报 joining，不能只用该字段判定有无画面。
临时实验未启用为默认策略，未验证 BMW、长时积压恢复或异常自动降档。

实看发现混合版右侧专辑封面上有约每 16 行重复的短横线，集中在 y<480 的 MPP 区域。
保留 S25 HEVC 输入和 2732×794 输出，改用整帧 x264（硬解后队列最多两帧，满时丢旧的
原始画面）后同一封面未见横线，用户反馈卡顿减轻但仍不够流畅。尚未区分硬编、拼接与
接收端解码的影响。一次重连前 50 帧已丢 55 帧，之后到第 200 帧未追加丢帧；不能用定速
回放的平均帧率代表交互流畅度。触摸、旋钮实测正常。

无声排查：ChairPlay 的 Windows 默认播放端点实际是开发板蓝牙耳机，应用有电平仍听不到。
仅将 ChairPlay 的 `audio.output` 显式选为电脑扬声器并重启接收端，确认扬声器会话有信号，
用户确认音乐恢复。此结论限 Windows 台架，不能解释 BMW 无声。

#### 2026-12-22：Rust 进程内整帧 AVC 与裁剪视图（实验构建）

`hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --native-avc` 在临时副本应用 `hardware/radxa-zero-3w/scripts/native-avc.patch`、
`hardware/radxa-zero-3w/scripts/native-avc.rs`。交叉构建需为 aarch64 的 `pkg-config` 提供 GLib、GObject、
GStreamer 1.22（含 base、app、video）的目标库及 `.pc`，板端另需 `h265parse`、
`mppvideodec`、`videocrop`、`x264enc` 等插件。该版本动态链接 GStreamer，不能作为
仅依赖 glibc 的常规发布包。普通构建不启用。测试用 `AAC_VIDEO_MODE=auto`，车机声明
2732×794 且未启用 HEVC 时，AA 声明 3840×2160 HEVC，输出 2732×794 AVC。

- 原 Python 子进程在 ChairPlay 重连时重复初始化，实测从插件扫描到开始读取首帧相隔
  约 5.7 s；Rust 版在守护进程启动时初始化一次（本板约 6 s，仍计入冷启动）。一轮 Python
  前 50 帧输出已丢 55 帧；Rust 显式裁剪版前 83 帧只丢 1 帧。输入不同，不能据此推算固定收益。
- 同一 S22 367 帧定速回放，Rust 显式裁剪四线程 363 帧、三线程 360 帧。改用 MPP NV12
  缓冲区的只读视图，保留父缓冲区，按实际两平面偏移和行跨度定位；UV 起点不能按 2160 行推算。
  四线程一轮 367/367，FFmpeg 严格解码通过，4 片/帧，VCL 与原 x264 显式裁剪样本逐片相同。
  各秒中位数再取中位数，裁剪 5.08 → 0.04 ms，处理总计 34.90 → 29.79 ms。算哈希会影响吞吐，
  另以 15 fps 送入核对，编码前 367 帧有效像素 SHA-256 全部匹配独立软解。此处只消除中间裁剪复制。
- 实时 S25 → ChairPlay，接收端在 `glfwSwapBuffers` 后只计 `fresh != null`，不计窗口重绘。
  显式裁剪版一个连续约 5 秒的窗口达到 29.6 fps；用户确认流畅度改善，切应用、展开抽屉仍有卡顿。
  视图版观测到约 1 秒输入 30 帧、输出 26 帧、丢 4 帧，队列 P95 49 ms，转码最高 124 ms；
  紧接着约 1 秒输出 30 帧、无新增丢帧，转码最高 56 ms。另有转码入口已有长间隔的窗口。
  入口是 Rust 收到视频事件的时刻，不能直接作为手机编码时刻。记录的耗时不含车侧呈现。
- `source` 统计输入间隔和入口积压，`in/out/drop/pending` 统计送入与输出（合成序号按 30 fps
  配对，向 AirPlay 仍用手机原 PTS），`screen` 统计发送泵。温度保护 82°C，退回直通的异常路径
  尚未实车验收。额外发热负载测试与实际交互需分开比较。

编码前队列深度对照：同一 367 帧实录 30 fps，四线程，按 1、2、2、1 顺序各两轮，
同时保持无线投影。以下延迟按两轮输出帧合并计算，丢弃帧不计入延迟，背景负载未固定。

| 队列上限 | 严格解码 / 输入 | 中位 / P95 / 最大 ms |
|---|---:|---:|
| 1 帧 | 732 / 734 | 30.26 / 51.21 / 93.67 |
| 2 帧 | 734 / 734 | 30.89 / 66.09 / 99.63 |

裁剪视图对照保留 2 帧。1 帧的 P95 较低但丢帧更多，尚未用相同的应用切换序列对照；
两轮 2 帧队列的 367 帧 VCL 均与原显式裁剪 x264 样本相同。

**交互回退与取证**：用户反馈视图版手感差于 Rust 显式裁剪版，已回退显式 `videocrop`；
`AAC_CROP_VIEW=1` 才启用需要 `capssetter` 的视图。两个不同投影时段分别记录到显式裁剪
2193 入、2167 出、26 丢，视图 1632 入、1600 出、32 丢。交互内容和采样时长不同，
不能用两段总体丢帧率证明裁剪方式导致卡顿。视图版 20 个丢帧窗口内，队列等待、编码和
处理总延迟的窗口 P95 中位数分别为 37.8、44.1、88.0 ms；无丢帧且每窗口输出 ≥15 帧
的 29 个窗口分别为 15.3、31.9、58.3 ms。屏幕流采样 skipped=0、queue=1。
并行回放会额外争用 CPU/VPU，后续区分投影与纯离线样本。

另试 GOP 60 及输出端 IDR 请求（离线请求序号 95 和 211，均命中，367 帧严格解码）；
较少 IDR 可降低样本码率，未证实能改善转场。当前实验构建保留 GOP 20，含输出端 IDR 请求。

#### 2026-12-22：暂停投影后的转场诊断（Zero 3W）

停止 `aacourier-shared`，同一 367 帧 HEVC 样本，四线程整帧 x264、QP 23、GOP 20、
原始队列 2 帧。连续 30 fps，显式裁剪 / 视图 / 视图 / 显式裁剪各跑一遍，每轮均 367 帧，
严格解码及 VCL 对照通过。合并各两轮，显式裁剪总延迟中位/P95 30.70/42.06 ms，
视图 29.26/49.23 ms；其中 x264 段中位 15.37 → 18.20 ms。去掉裁剪复制的耗时并不等于
整条链路节省的耗时；未分离 stride、缓存、DMA 映射等影响。

**停顿复现**：不改变帧内容和编码时间序号，每 46 帧在送入前额外停 750 ms，模拟稀疏输入
转动态。排除启动，显式裁剪 14 次恢复首帧均比连续回放同序号慢（中位 30.79 → 63.21 ms）。
一次采样的 7 次恢复，CPU 均报 1800 MHz，DMC 均报 324 MHz。另用 CPU 驻留时间复查，
18.47 s 中 18.27 s 在 1800 MHz，不能把全部尖峰归因于 CPU 调频。

**单变量复核**：显式裁剪、同样停顿，DMC `min_freq` 按 324、780、780、324 MHz 交叉，
`dmc_ondemand`、上限 1056 MHz 不变。每档 734 帧、14 次非启动恢复，全部输出。单位 ms：

| DMC 下限 | 恢复首帧中位 | 首帧硬解段中位 | 首帧编码段中位 | 恢复前 6 帧 P95 | 全程 P95 |
|---|---:|---:|---:|---:|---:|
| 324 MHz | 62.06 | 14.46 | 37.64 | 69.69 | 54.21 |
| 780 MHz | 32.04 | 10.11 | 15.94 | 45.10 | 45.48 |

这验证了本板内存调频对**停顿后首帧**的影响；不等于已经解释手机发送间隔、无线抖动或
真实 Drawer 动画中的全部丢帧。测后已核对 DMC 下限恢复 324 MHz，未写入开机配置。

同样停顿序列另按 528、1056、1056、528 MHz 补测。528 MHz 输出 729/734，恢复首帧中位
37.83 ms，前 6 帧 P95 47.63 ms；1056 MHz 输出 734/734，分别 29.16、38.24 ms。
选 780 MHz 下限，允许按需升至 1056 MHz，长时功耗待验。

共享模式的 `native_dmc.py` 每次 tick 核对存活子进程和 `native-avc`、`aa-online`
两个 PID 标记。前者由车机转发会话持有，后者表示 AA 已出首帧。ChairPlay 出图后仍可能没有
代表 iAP2 认证完成的 `car-online`，不能用它作为转码门禁。仅匹配时提高 Zero 3W 的 `dmc_ondemand` 最低频率；
`AAC_DMC_MIN_HZ=0` 禁用，`528000000` 可作低档对照。原值先写入运行目录，掉线、
回退或子进程退出后恢复。主管被强制结束时由 `ExecStopPost` 恢复，若管理员已改为
其他值则不覆盖。板上独立 systemd 单元以模拟就绪标记验证了子进程被杀和主管被杀
两种恢复路径；这项测试不包含无线投影。更新时须同时安装新服务单元和 Python 文件。

**S25 无线验证**：第一次 ChairPlay 已出图，因缺 `car-online` 下限仍为 324 MHz。改成
当前进程 `native-avc` + `aa-online` 后，重连自动升至 780 MHz；20 秒 100 次采样下限均为
780 MHz，实际 93 次 780、7 次 1056 MHz，板温 53.1–58.3°C。该会话前约一分钟送入 778 帧，
输出 760，丢 18，无待处理帧；ChairPlay 最快一组连续 5 个约一秒窗口显示约 23.5 fps。
曾单窗口丢 4 帧，转码最高 177.7 ms，其中编码段最大 110.9 ms。AirPlay 发送端采样
`skipped=0`，接收端 13 个统计窗口 `seqGapEvents=0`。调频生效，但实机切换卡顿仍存在；
两轮操作并非相同输入，不能据此推断改善百分比。后续无线掉线恢复见下。

用户确认 780 MHz 下限有明显改善。随后在线做单变量对照：首次 1056 MHz 在约 35 秒遇到
RTSP reset，AA 未断，约 2 秒后车机自动重连。此时实际观察到 DMC 下限恢复 324 MHz、
重连又升至 780 MHz。该轮以静态画面为主，不计入下表。随后三轮各 45 秒、225 次频率采样，
输入/丢帧取轮内首末转码统计之差；显示取 ChairPlay 连续十个约一秒窗口的最佳新画面速率。

| DMC 下限 / CPU 下限 MHz | 输入 / 编码前丢帧 | 最佳约 10 秒 fps | 峰温 |
|---|---:|---:|---:|
| 1056 / 408 | 344 / 5 | 11.42 | 57.8°C |
| 780 / 1416 | 1042 / 2 | 29.92 | 61.1°C |
| 780 / 408（基线） | 1011 / 20 | 29.98 | 62.8°C |

三轮接收端未记序号缺口。内存最高档这轮动态输入少，不能与另两轮比较吞吐。
CPU 提频轮和基线轮分别有 220、221 次采样已在 1800 MHz，均能持续约 10 秒接近 30 fps；
丢帧差异需同一素材、同一送帧节奏复核。已恢复 CPU 下限 408 MHz 及投影 DMC 下限 780 MHz。

#### 2026-12-22：CPU 下限与集中到帧对照

暂停投影，固定 DMC 下限 780 MHz、显式 NV12 裁剪、四线程整帧 x264、GOP 20、原始队列
2 帧。S22 实录每 46 帧额外停 750 ms，后续帧仍间隔 33.3 ms。CPU 下限按 408、1416、
1104、1800 MHz 再逆序各一轮。每档排除两次启动，统计 14 次恢复首帧；全程 P95 取合并
样本最近秩。耗时从交给转码管线到输出，不含输入等待和车端显示。

| CPU 下限 MHz | 严格解码 / 输入 | 恢复首帧中位 ms | 全程 P95 ms |
|---|---:|---:|---:|
| 408 | 734/734 | 31.93 | 45.63 |
| 1104 | 734/734 | 32.75 | 44.48 |
| 1416 | 734/734 | 31.50 | 44.88 |
| 1800 | 734/734 | 31.63 | 45.92 |

另模拟每 46 帧将一帧推迟 120 ms，后续仍按原定时间线送入，形成约 153 ms 空档后集中
到帧。408、1416、1416、408 MHz 各轮输出严格解码通过，合并分别丢 25/734、28/734，
转码 P95 81.18、77.64 ms。53 个缺帧全部在延迟帧后的第 1–6 帧。两类实验的 CPU
`time_in_state` 增量均只在 1800 MHz；当前没有证据支持常驻提高 CPU 下限，保留 408 MHz。
模拟证实集中到帧足以触发丢帧，未确定真实投影的间隔来自手机还是链路。两次测试后均已
核对原服务配置、CPU 下限及在线 DMC 下限恢复，ChairPlay 重新出图。

#### 2026-12-22：音乐短断与音视频同时抖动

ChairPlay 日志已报 1.2.5（安装目录仍叫 1.2.4）。标准 PCM 音乐流 type 100 的预缓冲
为 60 ms。用户反馈音乐短断前后，接收端 23:28:06.516、23:28:39.648、23:29:50.056
记录 `audio media: underrun, rebuffering`。各自所在约 5 秒窗口的最大收包间隔分别为
125、107、216 ms，序号没有缺口。间隔不是听感中断时长。板端 `overflow_samples`、
`unready_samples` 为零不代表接收机一直有数据可播。

Windows 与板端直接往返校时（用 Windows 时钟前后夹住板端取时，取最短 RTT 的中点；
WSL 时钟与 Windows 有秒级偏差）。第一次附近没有板端扫描，第二次比板端扫描开始早约
220 ms，第三次在扫描期间。单凭扫描无法解释全部事件。

投影并播放音乐后，在板端执行 `sudo python3 audio-gaps.py wlan0 --seconds 90`
（仓库中的脚本为 `hardware/radxa-zero-3w/scripts/audio-gaps.py`）。只取 IPv4/UDP 头，按当前守护进程源端口和标准 PCM 包长筛选；
内核先过滤再入队，检查 `observer_drops=0`。将 `gap` 的板端时间与同机
`journalctl -b -o short-unix -u aacourier-shared`、内核 `rwnx_cfg80211_scan` 对照，
再按时差对齐 ChairPlay `Receive: audio`。主机出站到接收端之间还包括无线驱动、空口和
接收线程调度。暂停音乐、切换歌曲、重连时需单独分段。

初步 95 秒采样期间没有板端扫描。两处转码入口窗口手机 PTS 最大间隔都是约 33 ms，
实际入口最大间隔 150、142 ms，相邻转码统计分别增加 5、2 个丢帧。该段没有接收端
音乐欠载，初版采样也未核对观测套接字丢包，不能据此倒推此前音乐短断的源头。

加内核过滤后复测 65 秒，观测 8865 个音乐包，观测丢包 0。23:33:21.339 板端音乐
出站间隔 94.98 ms；23:33:21.363 结束的转码入口窗口最大间隔 197 ms、PTS 最大间隔
33.34 ms；覆盖此时的 ChairPlay 音频、视频窗口最大间隔分别为 197、203 ms。音频序号
连续，未记录新欠载。该轮无板端扫描。可见出站前后都可能出现抖动；不同窗口的最大值
不能直接相减作单包时延。需同时测 AA 收帧和板端发送队列，才能进一步区分来源。

#### 2026-12-22：单热点漫游扫描与音乐预缓冲

共享模式连接的是车机的固定热点。关联后收发业务无需扫描其他信道；初次搜索和失联后
重新寻找热点仍需要扫描。NetworkManager 1.42.4 的 `nm_supplicant_config_add_bgscan`
对指定 BSSID 的连接跳过漫游扫描。`hardware/radxa-zero-3w/deploy/shared_wifi.py` 只查询已有缓存，SSID 唯一匹配
且最近 120 秒可见时，在本次 volatile 配置中指定该 BSSID。多候选、缓存过期、首次未发现
均走普通选网；指定热点激活失败时，下次凭据请求跳过一次指定。没有写入固定地址，
没有禁用系统扫描。连接过程中发现新热点、外部请求扫描等不受此策略保证。

Zero 3W 重连后，`wpa_cli` 当前网络的 `bgscan` 从 `simple:30:-70:86400` 变为未设置，
确认 BSSID 已指定。连续两轮各 90 秒，连接后没有新的板端扫描。ChairPlay 1.2.5 标准
音乐 60 ms 轮观测出站 12272 包、最大间隔 94.42 ms，接收窗口最大 97 ms，欠载一次；
在本地临时将媒体预缓冲改为 120 ms（其他流保留 40 ms），出站 12273 包、最大间隔
142.85 ms，接收窗口最大 142 ms，无欠载。两轮均无观测丢包和接收序号缺口。接收窗口
按终点落在采样区间计入；两轮操作不同，不能据此估计改善比例。该预缓冲仅为 Windows
接收器本次进程实验，原配置已还原，不适用于推断 BMW 的播放策略。

**逐帧定位**：`--native-avc` 构建可设 `AAC_AV_TIMING=/run/aacourier-shared/avtrace.log`，
指定服务可写且尚不存在的文件（0600，重启前先取回）。首行 `epoch` 为时间原点的 Unix
微秒；后续每行标签、通道、手机 PTS 和六列数字，时间单位均为微秒。`aa`：DATA 体长度、
首片头读完、末片负载读完、进入 DATA 处理、ACK 处理结束、片数；`pcm`：写入样本数、
写环前后、溢出数、两列保留；`push`：转码序号、送入时间、字节数、待处理数、两列保留；
`avc`：序号、转码出队后时间、解码/裁剪/排队/编码耗时；`screen`：帧字节数、入队前后、
屏幕队列长度、两列保留。屏幕入队不表示已上屏。按同一会话、通道、PTS 和出现顺序匹配，
音乐 PTS 可能重复。异步队列 512 行，满时跳过记录，最多 10 万行；未落盘的尾部可能缺失。
不记录音视频载荷。首轮看到单片 8200 B 媒体 DATA，手机 PTS 间隔 41.98 ms，板端消息间隔
147.13 ms，其中读完头到读完载荷 105.38 ms，末片到 DATA 处理和 ACK 合计 0.23 ms。
这里的读耗时包括等待网络和线程调度，不能仅凭它判定无线丢包。

随后的 60 秒同步观测有 8183 个出站包，观测丢包 0，出站最大间隔 28.07 ms；接收端
按窗口终点统计最大间隔 40 ms、欠载 0。其间一次相邻音乐 DATA 的 PTS 仅差 41.99 ms，
实际处理间隔约 175 ms；中间一帧 32262 B 视频占用约 145 ms（首片头至末片负载），
音乐头紧随视频 ACK 到达。也有连续音乐消息之间等头超过 140 ms 的情况。音乐经 PCM 环
定速发送，入口尖峰不必然传到接收端。本轮未重现欠载，不能把上述现象认定为此前短断的唯一原因。

**界面返回附近的周期性停顿**：23:52:00 连续 4 次视频转码入口间隔 137.3、136.7、
142.9、145.5 ms，对应 PTS 均间隔约 33.3 ms。首片头读完后至末片载荷读完均不超过
1.1 ms，集中到帧后丢 5 帧。同期 AA 媒体也有空档，ChairPlay 相邻约 5 秒窗口视频接收
最大间隔 144、146 ms，音乐 35、25 ms。板端内核未记录扫描。一段连续记录内每约 7 秒
出现一组，每组 4 次、相距约 230 ms。按同会话已出队序号之前的 5761 个输入统计，
141 个缺帧中 118 个落在 AA 音乐间隔超过 100 ms 的结束点前 40 ms 至后 240 ms 内
（该窗口包含 846 个输入）。

同步测板端到已连接手机的 350 次 ICMP 往返，按回复时间减 RTT 估计发出时间。落在 AA
音乐长间隔内的 38 次中位 51.8 ms，15 次超过 60 ms；其余 312 次中位 4.2 ms，无一次
超过 60 ms。ChairPlay 端未回 ICMP。说明手机路径也有独立于转码的延迟，仍不能区分
手机扫描、热点转发和其他无线调度；没有手机侧扫描日志。此处未记录按键，不能认定
返回操作触发了周期性停顿。

**转码队列定档（2026-12-23）**：`--native-avc` 构建默认 **3 帧**。`AAC_RAW_QUEUE=1..4`
可覆盖，非法值回退到 3。S25 → Zero 3W → ChairPlay 实测，4 帧时未感知丢帧但返回响应
较慢，切至 3 帧后用户确认明显改善。3 帧样本排除首 5 秒后 1986 帧中丢 5 帧，转码
中位数 32.2 ms、P95 77.4 ms；不同档位的操作和网络抖动不同，不作同素材对照。
仅调整裁剪后、x264 前的 NV12 队列上限；不预填，满时丢最旧的原始帧。2 → 4 额外两张
紧凑图像约 6.2 MiB，不含对齐和缓冲池。只吸收晚到后的突发，不能补上等待输入的空档。
比较时同时看缺帧和 `push` 到 `avc` 的 P95，按序号排除开头 30 帧及末尾尚未出队的输入。

#### 2026-12-23：AltScreen 与 HUD 并发预算（离线预检）

`--native-avc` 只把 `feed.video` 送入主屏转码器；`feed.cluster` 有独立队列和
`run_alt_screen`，按 H.264 直转 stream 111。HUD 发送的是 iAP2 RGI 信件。两者均不再开
一套 x264；仍需承担手机第二路编码、板端封装/加密及无线收发。AA 侧共用一条 TCP，
独立转发队列无法消除入口阻塞。

复核 12 月 13 日模拟器双屏导航实录，两路 SPS 均为 800×480。按 AA DATA 的手机 PTS
统计滑动半开窗口，扣除 2 B 消息号和 8 B 时间戳，单位为视频有效载荷，非无线实测速率：

| 流 | 帧数 | 平均 Mbit/s | 最大单帧 B | 最忙 100 ms 折算 Mbit/s | 最忙 1 s Mbit/s |
|---|---:|---:|---:|---:|---:|
| 主屏 | 2512 | 0.636 | 77130 | 10.39 | 3.27 |
| 仪表 | 2172 | 0.958 | 162819 | 13.10 | 3.86 |
| 两路按 PTS 合并 | 4684 | 1.593 | — | 13.59 | 4.78 |

两路峰值不同时出现。同期日志里可解析的 96 封导航信件跨 93.26 秒，`Letter::encode` 的
消息体合计 3645 B，最忙一秒 157 B（不含封装，未覆盖车道）。当前单网卡直转仪表还要
再发一遍：若 162819 B 的一帧收发都落在同一 100 ms 窗口，仅该帧就相当于板端合计
26.05 Mbit/s，未计热点转发、协议开销及重传。

另取本次 3 帧缓冲的 S25 主屏记录，约 202 秒内按 AA 收齐和 CarPlay 入队时间合计
HEVC 入、AVC 出，平均 3.06 Mbit/s，最忙 100 ms 46.85 Mbit/s，最忙 1 秒 16.04 Mbit/s。
这不是空口计数，两次录制不能作为同场峰值相加。固化后按主屏基线、加 HUD、加仪表、
三者同时运行对照；记录仪表实际尺寸、两侧每 100 ms/1 s 字节、IDR 重合、AA 头到载荷
耗时、主屏排队和丢帧、音乐欠载、温度。重点测导航开始、切回地图和两屏补关键帧，
先验证是否有争用，再决定是否需要调度；不丢弃压缩参考帧。

#### 2026-12-23：固化部署及 ChairPlay 双屏初验

固化 `63e69de` 的 ARM64 `--native-avc` 产物和共享服务。安装前逐文件备份，保留有线 SSH
和配对记录，移出旧音频调试覆盖；服务无临时 drop-in。板端重启、ChairPlay 保持运行时，
服务自动启动，约 40.5 秒 AA 会话建立、41.1 秒首帧入队。已验证默认三帧、4K HEVC 输入、
2732×794 AVC 输出、出图时 DMC 780 MHz，服务停后回 324 MHz。媒体 PCM 与接收计数正常。
整套断电冷启动、BMW 和实际导航播报不由此验收。

ChairPlay 开启声明 1440×540 AltScreen 后，板端选择 AA 1280×720；车端建立流 111。
AA 因重配退出后未自动回连，重启共享服务后主副屏均渲染首帧，约 38 秒时手机已发送
204 帧主屏、560 帧仪表及 861 个媒体事件。观察到主屏块状花屏，未确认原因，已关闭
AltScreen；同时用户切换地图，之后单屏截图正常。不能把恢复归因于其中单个动作，也还
不能归因于无线带宽或解码。已看到 ChairPlay 发 0x5200；测试时未发起活动导航，尚未
确认现场导航信件到达。实验室双屏转发 5 项集成测试和导航/视频同会话回放均通过。

之后重新启用 AltScreen 并显式打开 ChairPlay 的独立窗口，接收端再次渲染两路；截图中
副屏显示地图，主屏显示媒体应用。ChairPlay 的 Music 按钮通过 `requestUI("nowplaying:")`
发出，AACourier 保留原屏幕归属应答，并向 AA 发 65537 按下/抬起，由 AA 打开当前媒体
应用。Maps 按钮通过 `requestUI("maps:")` 映射到 AA 导航键 65538 的按下/抬起。
双屏运行时实测先按 Music 打开当前媒体页，再按 Maps 返回高德地图，音乐继续播放。
无 URL 的 `requestUI` 不注入按键。 ChairPlay 的 Siri（默认 `S`）通过
`requestSiri` 的按下/抬起映射到 AA 语音搜索键 84，预热不注入。双屏台架实测按下后
主屏出现 Android Auto 的语音浮层；本次未验收麦克风上行和识别。

仪表地图缩放：车机的 `changeMapZoomLevel` 必须指向选中的 AltScreen UUID。按 DiPlay
命令约定，`zoomDirection=0` 放大、`1` 缩小；各发送一次 AA 按下／抬起（键码 168／169），
仅走已打开的仪表输入 ch11。实验室验证了 UUID 过滤、未知方向忽略、按键序列以及主屏 ch3
不收到缩放。已部署到 Zero 3W；S25 上的地图应用是否响应这些键、BMW 实车使用的方向值，
仍待验证。

双屏随后再次花屏。原 AA 接收端只用一个明文分片槽，两个通道的首/尾片交错会丢掉完整
视频 DATA。新增假手机的两通道交错序列，旧代码漏帧，改为按通道重组后两路载荷逐字节
一致，各只回一个 ACK。ARM64 修复版上板后两路重连并渲染，首次同步截图未见花屏；还需
更长的双屏动态复测才能确认本次台架花屏是否全部由该缺陷引起。

随后补齐 Phone 和语音上行。`mobilephone:` 转为 AA `KEYCODE_TEL`（65540），实测打开电话页。
手机发 ch9 0x8005 后，按车机声明的共同 PCM 格式切换 MainAudio，麦克风样本转成 16 kHz
单声道、20 ms 一包，按 AA ACK 限制在途数据；关闭后回到 MainAudio/Media。台架已看到
S25 请求开/关、ChairPlay 开启 PCM16 麦克风和板端收到至少 250 包，媒体恢复。假手机
逐字节验证 ch9 音频、开关应答和 ACK 额度；未验真人语音识别或双向通话。

板子放入密闭空间后开启独立 1 小时采样，每 5 秒记录 SoC/GPU 温度、频率及投影标记；
80°C 时停止共享投影。部署有计划地重启过服务，长稳按新版本出图后的时段计算。
固化复核时已连续采到 440 秒，峰值 SoC 58.9°C、GPU 53.8°C。采样中 AA 在线标记未消失、
服务自动重启为零；该时点未满一小时，不作长稳结论。板上程序与本机 ARM64 构建的
SHA-256 一致，从 `/usr/local/bin/aacourier` 启动，无临时 systemd 覆盖。

HUD 单独核对：同一会话已有 3 封 AA 导航信件（`0x5201`、`0x5202`），ChairPlay 发出的
`0x5200` 已见于无线 RFCOMM 日志；尚无接收端收到回送信件的记录。发送泵等待 AirPlay
内 iAP2 订阅，RFCOMM 上的订阅不能据此视为已进入该泵。AltScreen 的地图是视频，不能
作为 HUD 元数据接收或渲染的证据。

ChairPlay 源码的运行期 iAP2 入口等候 AirPlay type 130；当前发送端的车机隧道走
`iAPMessage`，这段会话没有 type 130 SETUP。台架新增一次性 `AAC_RGI_RFCOMM_PROBE=1`：
仅在车机确认了 Wi-Fi 端点、原 RFCOMM 链路有有效订阅且匹配 Identify 的组件后，按顺序
回一封合成转向与路线消息。不广播真实目的地，不接入常规投递；不开开关就不发送。验证
订阅同读交付、正确组件和停订门控。ARM64 探针已备好，先保留密闭长稳的原运行版本，结束后
单独启动探针，对照接收端 `RX 0x5202/0x5201` 与 HUD 实际渲染。

车机环境状态：建立 AirPlay 会话时读取 `/info` 的 `rightHandDrive` 和 `nightMode`。
驾驶员侧进入 AA SDR（左=0、右=1），与仪表屏声明共用建链协调；车机迟到且驾驶员侧
不一致时只按已有的重配流程重建一次。夜间状态由 `setNightMode` 即时更新 AA ch1
SensorBatch，首拍与周期拍保留当前值，不触发 AA 重建。缺省保持左舵与白天，`AASDR=dhu`
仍原样重放其固定 SDR。已在实验室验证 CarPlay 命令入口与 AA 收到的 SDR、日夜字节及
同会话切换。ARM64 版于 2026-12-23 部署到 Zero 3W；重启服务后手机和 ChairPlay 自动重连，
主屏恢复 2732×794 H.264（`raw_queue=3`），仪表屏 stream 111 和媒体音频也恢复。接收端日志
仍出现媒体欠载并重新缓冲。密闭温度采样跨重启保留，部署前后的运行时长分别统计。实车右舵
布局与行驶中日夜切换仍待验证。

#### 2026-12-21：Windows 独立接收端 ChairPlay（源码核对与无线实测）

[ChairPlay v1.2.4](https://github.com/NumberOneBot/ChairPlay/releases/tag/v1.2.4)
使用 [DiPlay 0.2.22](https://github.com/shihabal3amri/DiPlay/tree/28d6002ba00320f0ba745212160b08759e4f60b9)，
可独立于 catplay 对照发送端，与先前的 Android DiPlay 共享协议核心。以下为源码行为，非 BMW 结论。

- `IphoneSelection.kt` 自动筛选蓝牙主类 Phone；板子不一定属于此类。Windows 配对后，可在便携版
  `settings.properties` 用 `iphone.address` 指定本次板端控制器地址并重启。`WirelessParts.kt`
  主动拨 `…cafe`，对应板端入站服务。PC 用路由器 Wi-Fi，保留板端有线 SSH，在本机引导页填写
  共享网络。设置、配对和原始日志留在本地。切换对照手机时须同步切换选择，不能只断开板子。
- `BringUpStack.kt` 等待活动会话的 `disableBluetooth` 和 iAP2 隧道就绪，两项均成立才主动关闭
  蓝牙引导，保留 Wi-Fi。AACourier 当前未主动发送此命令。首次对照记录隧道就绪、RFCOMM 结束、
  重拨与 RTSP 关闭的相对时刻；不能把蓝牙引导结束等同于投影结束，也不能据此解释 BMW 的 25 秒。
- 音频对照选 **Audio → Music → Standard**（`audio.music.mode=standard`），关闭缓冲音乐变量。
  DiPlay `AirPlayInfoPlist.kt` 默认 48 kHz 下 100/media、101/default 都接受单双声道 PCM；
  102/media 另列 AAC-LC。`CarPlayMediaEngine.kt` 实时流在首包建立本地时间原点，反馈按 RTP
  时钟与 `audioLatencyMs` 估算 `sampleTime`，并附同步 NTP；反馈不是扬声器出声证明。ChairPlay
  的 `timing-upstream.gradle.kts` 等待首次同步再处理 SETRATE 针对缓冲流，不是实时 PCM 的启动条件。
- 用同一接收器、输出设备与音量，分别记录 iPhone 和板端的实际 stream type、audioType、格式、
  `measuredHz`、资源命令及可听结果；Standard 也不保证 iPhone 选择 PCM。返回原生界面后观察
  至少 40 秒再恢复，区分原会话存活与重连成功。首次查日志可设 `log.level=debug`。

**工作室实测**：Windows 11 便携版按上述配置主动拨入，板端自动入网，约 5.6 秒后完成两路音频
SETUP。ChairPlay 声明 2732×794，零转码 H.264 有效画幅 1920×558，接收器回退软件解码并渲染
首帧。**用户确认画面铺满、有声音**。标题显示 1.34×，与窗口宽 2564 / 有效帧宽 1920 一致；
`WindowTitle.kt` 按帧缓冲与画面的宽高比值取较小者。这是接收端缩放，不是板端编码到原生尺寸。
100/media 为 48 kHz 双声道 LPCM（0x8000），每包 352 帧，
接收端记录 `modesChanged`，前 7300 包 `authFailures=0`，板端前 1250 个媒体事件未溢出、
未丢弃未就绪样本。初段测得 RTP 时钟 48093 Hz，约 52 秒时反馈估计位置领先接收进度 119 ms
（`overrun=true`），需对照长播与停播边界，不能据此判断实际听感。101/default 协商为 48 kHz
单声道，采样时 ch4 无数据。此次没有观察到 type 130 SETUP，不能据主屏和媒体成功推断运行期
隧道已建立。BMW 上新版媒体借用策略及实际出声仍待验。

**同屏 HEVC 对照（S25 无线）**：ChairPlay 改为 `video.codecs=h264+h265` 并重连，SETUP
明确返回 `hevc`，`/info` 有 `hevcInfo`。原 AA 会话因显示重配退出，2 秒后板端尝试 HFP 召回；
蓝牙仍连接但 AA 未恢复。单独重连 HFP 也未见投影，随后仅断开并重连这台手机的蓝牙设备，
AA 会话 #2 建立，手机直接编码 3840×2160 HEVC，板端改写 SPS 为 2732×794，无像素转码。
这次人工重连不是自动恢复验收，不在常规流程主动断开手机。

同一 AA 会话、同一 2564×794 窗口，ChairPlay 先用 D3D11VA，再设 `video.decoder=software`
重连车侧，两次均渲染 H.265 首帧。标题从 0.54× 变为 0.92×，而精确裁剪预期 0.94×。
`WindowLoop.kt` 用解码帧尺寸计算倍率；差异提示解码路径对裁剪的处理不同，需核对边缘和
实际解码尺寸，不能把已出帧等同于精确铺满。BMW 仍未协商成功 HEVC。当前 AA 协议定义
`MediaCodecType` 只有 H.264 BP，没有可直接切换的 H.264 Main / High 枚举。

**HEVC 左侧黑边与触摸偏移**：用户确认软解铺满、更清晰，但点击疑似偏移。ChairPlay 1.2.4
原始截图实为 2774×794，宽出 42 像素，符合 FFmpeg 将左裁剪 554 向下对齐为 512。
`TouchMapper.kt` 按整幅解码图归一化，而 HID 和 AA 都按 2732×794，误差左大右小。
本机便携版在 `VideoDecoder.openContext` 的 `ctx.flags` 追加 `or AV_CODEC_FLAG_UNALIGNED`，
保留软件解码，用独立 `exact-crop.jar` 优先加载重编的 `VideoDecoder.class`（从 `ChairPlay.cfg`
移除该 classpath 行并重启即可回退）。同一 AA 会话重连后原始截图 2732×794，首个亮像素列
从 61 移到 19，恰好消除 42 列，标题 0.94×。保留 AA 原生任务栏留白；用户确认鼠标点击、D-pad 均正常。
该对照仅针对 ChairPlay 软件解码，不能用固定 42 像素修正 BMW 或 D3D11VA。

#### 2026-12-21：S25 → Zero 3W → ChairPlay 无线稳定性基线

恢复裸 avcC 后，H.264 1920×558 零转码，车侧连续 3629 秒、AA 连续 3678 秒。
原计划两小时，提前结束性能采样，保留投影。每 5 秒一次，共 483 个样本（40 分 15 秒）：

| 指标 | 平均 | P95 | 采样峰值 |
|---|---:|---:|---:|
| 整机 CPU（四核合计 100%） | 7.93% | 9.75% | 12.43% |
| 桥接服务 CPU（单核 100%） | 14.48% | 17.62% | 25.31% |
| 温度 | 65.1°C | 66.3°C | 66.9°C |
| wlan0 收 / 发（Mbit/s） | 1.81 / 1.81 | 2.30 / 2.29 | 5.98 / 5.99 |

进程 RSS 13300 → 13556 KiB，FD 始终 32；没有观察到热限频、会话重建、降档或服务重启。
ChairPlay 窗口统计：视频 14936 包未见序号跳跃，媒体 329468 包，5 次跳号共 12 包、
迟到或重复 12 包，最长媒体到包间隔 231 ms，认证错误、板端音频溢出均为零。不能由计数
相抵推断无丢包或无听感中断。心跳间视频约 5.2 帧/秒，属于日常混合负载，并非持续 30 fps
或 HEVC 转码热稳态测试。

#### 2026-12-21：接收端缩放与 H.264 格式描述对照

ChairPlay 1.2.4 的 [PictureGl.draw](https://github.com/NumberOneBot/ChairPlay/blob/v1.2.4/src/main/kotlin/io/github/numberonebot/chairplay/media/PictureGl.kt#L76-L82)
按 `min(窗口宽/解码宽, 窗口高/解码高)` 设置居中的 OpenGL 视口，允许放大，纹理使用线性过滤。
触摸按同一矩形逆算。这里没有发送端指定的缩放倍率。BMW 既有 8 次成功 SETUP 的主屏 `zoom`
均为空，`bits=10` 在 catplay 定义里是旋钮和高精度触摸。两次含视区的应答只有单一视区。
常规转发与轮测现共用显示几何日志，含物理尺寸、初始视区、逐视区安全区及圆角声明。

- **SAR**：同一 1920×558 标尺用 `h264_metadata=sample_aspect_ratio=…` 分别设 1:1、683:480、
  480:683。三次 VCL 及解码像素一致，显示宽高比变为 320:93、1366:279、51200:21173。
  SAR 表达非方形像素，无法同时等比放大两轴。不能用 683:480 直接代替 1.423× 缩放。
- **格式描述**：`cargo run -p airplay --example scale_probe -- <新目录>` 生成三份离线配置帧。
  外层 16/20 固定 1920×558，40/44 为零。`raw` 为 44 B 裸 avcC；`source`、`display` 置
  `UseFormatDescription`，用 138 B avc1 样本条目包装同一 avcC，仅条目宽高分别为 1920×558、
  2732×794，后者是刻意与 SPS 不同的诊断值，非标准目标矩形。catplay 逐帧回读、ChairPlay
  发布包的 `ScreenCodec.detectConfig` 均取回相同参数集；接同一标尺 IDR 后 FFmpeg 严格解码
  得到相同 1920×558 像素。只验证了解析和解码，不代表 BMW 接受此封装或会放大。
- **下次实车**：优先在已正常出图的会话试 `AAC_VIEW_AREAS=1`，确认实际启用并记录主屏几何。
  1920×560 居中于 2736×800 时左上 10% 标记约在 (600,176)，按视区铺满约在 (274,80)。
  若仍居中，再单独评估 avc1 封装；先确认等尺寸 `source` 可见再比较 `display`。已接入实验版发送路径，BMW 尚未测试；旧的两组外层视频头已做过实车对照，无需重跑。

**独立实验构建**：`hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --avc-probe` 在临时副本再应用
`hardware/radxa-zero-3w/scripts/avc-scale-probe.patch`。实验二进制仅对 2732×794 主屏、1920×558 H.264 生效。
在板端 `/run/aacourier-shared/avc-probe` 写 `source` 或 `display`，然后重新建立车侧屏幕流；
每条流只在 SETUP 时读取一次，避免中途切换解码参数。删除标记并重连恢复裸配置。检查
`[avc-probe]` 记录及接收器的配置长度、首帧和可见边界。`display` 是尺寸不匹配的实验，
须先通过 `source` 对照；普通构建不读取标记。视区画布 2736×800 不适用这个实验。

**S25 无线实测**：Zero 3W 三种模式分别通过 `native_screen`（含 HEVC、视区及主屏隔离）。
同一 AA 会话仅重建 ChairPlay 车侧，按裸 avcC → avc1 源尺寸 → avc1 目标尺寸顺序发送。
ChairPlay 1.2.4 收到的配置体分别为 36、130、130 B，均提取 36 B 参数，均成功渲染首帧，
三张原始截图均为 1920×558，窗口倍率均为 1.34×。这验证了两种 avc1 条目能实际传输，
并未改变 ChairPlay 的缩放行为。BMW 是否支持该封装、是否按条目尺寸缩放仍需单独验证。

#### 2026-12-21：是否存在要求车机放大的标志位？

- [Apple WWDC19 01:00](https://developer.apple.com/videos/play/wwdc2019/252/?time=60)
  描述的常规路径是车机给出物理尺寸与分辨率，手机按所给尺寸生成 H.264 流；
  [06:40](https://developer.apple.com/videos/play/wwdc2019/252/?time=400) 的动态调整依赖多个预先声明的视区，
  过渡中手机报告 UI 区域以同步车端动画。[WWDC23](https://developer.apple.com/videos/play/wwdc2023/10150/?time=78)
  也把 ViewArea 描述为 UI 绘制边界。均未给出任意低分辨率视频强制铺满的指令。
- 旧版 [AirPlayCommon.h 320.17](https://github.com/45clouds/WirelessCarPlay/blob/51145ef55f8dd9f1cbadd58353cacb5e0ca215e9/source/Sources/AirPlayCommon.h#L2053-L2061)
  偏移 6 的 `0x10` 当时未用，偏移 7 的 `0x01` 是阻止屏保。该代
  [VideoConfig 处理](https://github.com/45clouds/WirelessCarPlay/blob/51145ef55f8dd9f1cbadd58353cacb5e0ca215e9/source/Sources/AirPlayReceiverSessionScreen.c#L545-L555)
  读取时间戳标记及 16/20 宽高。版本差异不能忽略：同一旧表的 `0x08` 也曾未用，现代实现却用于格式描述。
  [CP Bridge](https://github.com/hatak30/cp-bridge/blob/main/app/src/main/oss32/carplay/cp_screen.c#L55-L68)
  的 110 SETUP 多 `timestampInfo`（各阶段时间点），未见缩放参数。iAP1 `SetDisplayScaleFactor`
  属于 VoiceOver 事件枚举。三者均不足以支持试开未知位。
- [普通 AirPlay iPad 样本](https://openairplay.github.io/airplay-spec/screen_mirroring/stream_packets.html)
  配置包和视频帧偏移 40–63 都是六个小端 float：`864,648,208,36,863,647`。配合
  [1280×720 显示声明](https://openairplay.github.io/airplay-spec/screen_mirroring/http_requests.html)，
  `(208,36)` 恰好居中，末两数是宽高减一。两包偏移 6 均为 `0x06`，无需 `0x10` 即有该组数据。
  [UxPlay](https://github.com/FDH2/UxPlay/blob/master/lib/raop_rtp_mirror.c#L602-L617) 也读取这组值，
  但可见宽高也有直接等于源宽高的情况。该 iPad 示例只证明有此布局，无法确认其为 CarPlay 目标矩形。

实验构建沿用 `avc-probe` 标记，新增 `rect-center`、`rect-origin`、`rect-fit`。三组均用裸 avcC、
保留原标志与 PTS，在 VideoConfig 和每帧 VideoFrame 写 40/44=1920,558。前两组末两数同为
1919,557，只将 48/52 从 406,118 改为 0,0；后两组原点同为零，仅把 56/60 改为 2731,793。
先看是否发生平移，再看是否发生缩放；只平移不等于能放大。每组重新建立车侧屏幕流，
保持单一 AA 画幅，结束删除标记并重连。`hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --test-avc-probe`
核对公开样本和对照组；`--avc-probe` 构建 ARM64 实验版。未在 BMW 上验证这些新增组。

#### 2026-12-21：零转码视区与 32 片混合编码对照

**零转码**：正常投影可选 `AAC_VIEW_AREAS=1`（默认关闭，不触发轮测）。车机明确启用
`viewAreas`，且只有一个原点为零、尺寸偶数、完全落在屏幕内的有效视区时按它排版；
多视区、偏移或无效声明回退到原画布。`LABCAR_MAIN=2736x800 LABCAR_VIEW=2736x798`
可复现 MGU-43 的画布及视区。`native_screen` 以 AVC 和 HEVC 关键帧验证了 4 种组合：
普通模式 1920×558 / 2732×794，视区模式 1920×560 / 2736×798。视区描述的是视频内
布局，不保证放大。实车应确认日志中车机确实启用能力，比较画面边界，不能仅凭 SETUP 判定全屏。

**混合编码，仅离线实验**：一次硬解后分两路，系统 MPP 仍编码 2732×794 全图，保留前
30 个宏块行（480 像素）；x264 仅编码下部 2732×314，用两个 slice。按相同 PTS 对齐，
复用 MPP 的 SPS/PPS，改写下部 CAVLC 片头的宏块起点、帧号、IDR ID、POC 和 QP。
仅匹配测试过的参数集和 GOP，不能用于任意 H.264。在板上从仓库根目录复现：

```sh
python3 hardware/radxa-zero-3w/scripts/bench-hybrid.py encode raw.video trial
python3 hardware/radxa-zero-3w/scripts/bench-hybrid.py join trial/top.h264 trial/bottom.h264 trial/mix.h264
ffmpeg -v error -xerror -i trial/mix.h264 -f null -
```

S22 实录 333/333、格图 120/120 均为每帧 32 片并通过严格解码。板上重复跑 S22：
编码段 CPU 122.6%（单核 100%）、峰温 62.2°C、两路都完成的中位/P95 延迟 30.4/33.5 ms，
**不含离线拼接或 AirPlay**。另一次短测 P95 为 99 ms，动态格图约 300 ms。参考图为两路
独立解码后上下拼合，非原始输入；对照合成码流解码，S22 平均/最差帧 PSNR 约 58/45 dB，
格图约 41/35 dB。跨界运动补偿、去块和两路缩放差异仍需解决；未接入正常投影或验证 BMW 显示。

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

#### 2026-12-25：显示重配后自动恢复 AA

Zero 3W 与 A733 共用的 `deploy/bluez_aa.py` 在确认 `aa-reconfigure` 属于刚退出的
原手机后，等待自行接入并尝试 HFP 唤醒。18 秒后仍未恢复时，在原有召回门禁放行后，
仅对原手机执行一次蓝牙 Disconnect，再经正常 tick 定向 Connect。活跃 AA、新的
WPP 引导、用户退出、会话标记变化或恢复窗口过期时取消。不会按画面静止判断掉线。

A733 + S25 + ChairPlay 实测重配后约 23 秒触发一次蓝牙重连，再过约 7 秒 AA 恢复，
主屏与仪表屏均重新发送配置与关键帧。Zero 3W 已包含共享代码修改，尚未部署或真机验证。

#### 2026-12-26：实车复验（黑框、双流无声）与去除自动降档

车主用 Zero 3W + S25 实车复验：主屏有画面、四周黑边，**音乐与导航播报均无声**，
D-pad 操作正常。随后取回的 BMW 会话日志显示，车机未启用 HEVC，板端声明的是
H.264 1920×1080、有效画幅 1920×558，并执行 SPS 裁剪。该会话没有运行 2732×794
原生转码路径。板端系统时间未同步，日志日期为 12 月 24 日，需按启动周期及会话内容对照。

媒体 PCM 计数持续增长，主音频 SETUP 为 48 kHz 立体声，辅流沿用 48 kHz 单声道并提示
车机未声明对应格式。计数不能证明内容非静音，SETUP 也不能证明车机已播放。当前日志缺少
写环、发包与音频资源归属证据，无声原因仍待定位。此前 ChairPlay 的音乐恢复仅属台架验证。

本次已从当前工作区构建 `--native-avc` 并安装到 Zero 3W 的 `/usr/local/bin/aacourier`，
SHA-256 为 `5564117aaed7c9347b1263c3412765026b01224d18d25b7181296e41122d01a9`。
执行权限为 0755，动态库完整，`--help` 可运行，转码所需插件均可用。共享服务重启后 active，
自动重启次数为零。旧主程序保存在 `/var/backups/aac-native-avc-sRvbvX/aacourier`。
本次仅更新主程序，尚未验证新的 BMW 会话、原生转码出图或车内出声。

**去除自动降档与档位记忆**：主屏选码失败只结束会话，下次建链重选同一档；不再写
`video-*.json`，`AAC_VIDEO_MODE=retry` 一并移除（`h264` / `1440p` 手动限制保留）。
动机：降档路径正是实车黑框的来源，宁可无画也不退回 1920×558。代价与回归以
`video_fallback` 新契约钉住：车机声明 HEVC 而手机拒绝时，每次重建都重新声明同一档，
`aa-online` 不出现、车机 0 帧。手机侧 12 秒 HEVC 无关键帧超时保留为会话存活判定。共享引导脚本仍写
`phone-hint` 文件，Rust 侧自此不再读取（仅清理无害）。

**1:1 或转码（同日补改）**：按车主要求，`--native-avc` 构建对 2732×794 非 HEVC 车机
收敛为单一原生档——握手即向手机声明 4K HEVC（有效 2732×794），板端转码后按车机
原生尺寸 1:1 交付；转码器不可用（启动缺失或管线中途失效把 READY 置 false）即无
画面。为此删除了选项表里的 `fit` 信箱档、GStreamer 失效时"重建直通会话"的守卫和
`connect()` 里按 `native::available()` 的重选；`native-avc` 运行时标记改为仅在转码
真正可用时置位（DMC 升频不空转）。手动 `h264` / `1440p` 对这类屏失效。补丁经独立
副本逐字节验证应用结果，并用同接口的 GStreamer 桩在宿主机 `cargo check` 通过；真实
`native-avc.rs` 本轮未改。普通构建不变，BMW 上车应部署转码构建。


#### 2026-12-28：BMW 原生画幅通过，双路音频仍无声

车主确认上次实车已实现完整 2732×794 画幅，音乐及导航播报仍无声。
取回启动周期 `e12a5b0106e64cd8becab448cb504385` 的共享服务日志，确认主屏为
3840×2160 HEVC 输入、有效 2732×794，板端持续输出 AVC。会话持续约 22 分钟，
媒体 PCM 累计 126124032 个样本，导航 PCM 累计 3125248 个样本。
MainAudio SETUP 为 48 kHz 立体声，AltAudio 为 48 kHz 单声道，后者仍提示未声明
对应的 48 kHz PCM 能力。该会话未开启详细音频日志，无法据此确认 PCM 非静音、
写环成功或车机已授予主音频资源。

Zero 3W 主程序 SHA-256 仍为 `5564117aaed7c9347b1263c3412765026b01224d18d25b7181296e41122d01a9`。
已在 `/etc/aacourier/aacourier.conf` 开启 `AAC_AUDIO_TRACE=1` 并重启共享服务，
状态 active、NRestarts=0。原配置及权限记录备份在 `/var/backups/aac-audio-dec28/`。
下次车机会话将记录 `/info` 音频能力、初始及变化后的归属、两路写环与丢弃计数。
板上时间仍未同步，按启动 ID 对照日志。


本轮上车前已确认 `AAC_AUDIO_TRACE=1` 写入持久 EnvironmentFile，当前共享服务进程
已继承，且 `aacourier-shared` 开机启用。此开关同时覆盖 AA 音频焦点、START 配置索引、
STOP，以及 CarPlay 音频能力、归属与写环计数。日志使用持久 journal，并在
`/etc/systemd/journald.conf.d/60-aacourier-field.conf` 明确设置 `Storage=persistent`、
`SyncIntervalSec=5s`，减少意外断电时末尾日志丢失。原 drop-in 是否存在的记录保存在
`/var/backups/aac-audio-dec28/journald-field-state.json`。已执行 `journalctl --sync` 与 `sync`。
此配置不采集 PCM 内容或逐包 UDP，单凭这些日志仍不能证明车机实际收到或播放音频。


#### 2026-12-29：车主实测无声、下一首无效、Media 退出投影

本轮实车反馈为显示正常、旋钮正常、无声音；下一首无反应，按 Media 后 CarPlay 退出。
当前启动 ID `fc7a581f52e84f4c855e5ffd62256383` 只有蓝牙引导循环，未记录 AACourier
车机会话。对应实车会话在前一启动 ID `b6baf3fbcaa4453093aabf6a4038e486`，
持久日志已落盘并取回。

该会话 41s 建立 BMW MGU-43，车机 `/info` 声明 MainHighAudio/Media 只支持
AAC-LC 48 kHz stereo，AltAudio/Default 只支持 Opus 48 kHz mono。现代码仍为
MainAudio/Media SETUP PCM 48 kHz stereo、AltAudio/Default SETUP PCM 48 kHz mono。
AA 媒体峰值 250 事件/1.024M 样本，导航峰值 61 事件/124,928 样本；两路写环
`unready_samples=0`、`overflow_samples=0`。这证明板端送入 CarPlay 发送环，不能证明
BMW 接收、解码或混音。初始音频归属为 Accessory，媒体开始后本地状态转为 Controller。
日志未见 BMW 对该变更的后续资源应答记录。

本轮内 CarPlay Screen socket 曾关闭，随后会话重建。AA ch5 START config=0 持续，
ch4 导航 START config=1 后收到 STOP，说明手机确实停止导航音频通道。用户按 Media
后车机退出的时间点没有 HID 逐条追踪，无法判断是按键导致主动退出还是按键无效后
车机自身关闭会话。当前会话的两次 CarPlay 建立也都因 `iAP2 Link(RetransmissionsExceeded)`
结束，需将链路不稳定与按键现象一并考虑。

本次已在持久配置中追加 `AAC_INPUT_TRACE=1` 并重启共享服务；下次实车会记录 HID
报文长度、设备和解码事件，以便确认下一首及 Media 是否送达输入翻译层。


#### 2026-12-30：实车复测，输入追踪已生效

车主反馈表现未变。回工作室后取回上一启动
`0240edb8deae4c1195fe0211060e778e` 的完整可读 journal，当前工作室启动为
`f2182ff1c17f4ec88939602785103db3`。板上时钟仍落后，按启动 ID 和单调时间对照。
本机日志位于 `~/tmp/aac-bmw-20261230/`，另提取 `field-service.log` 和
`field-events.log` 方便核对。板上程序 SHA-256 仍为
`5564117aaed7c9347b1263c3412765026b01224d18d25b7181296e41122d01a9`。
当前服务环境确认继承 `AAC_AUDIO_TRACE=1` 和 `AAC_INPUT_TRACE=1`。

- 45.026s 建立 BMW MGU-43 会话，继续使用原生 2732×794 画幅转码路径。
  65.797s 收到 AA ch5 START config=0，65.819s 通告借用主音频。
  108.238s 写环计数为 1000 个媒体事件、4,096,000 样本，未就绪和溢出均为零。
  109.789s AA 接收侧心跳为 1036 个媒体事件、4,243,456 样本。
  两者是不同统计位置及时间点，不能把后者当成已发送或车机已播放。
- `/info` 仍仅在 MainHighAudio/Media 声明 AAC-LC 48 kHz stereo，
  AltAudio/Default 声明 Opus 48 kHz mono。实际 SETUP 仍为
  MainAudio/Media PCM 48 kHz stereo 和 AltAudio/Default PCM 48 kHz mono。
  这两项选择没有对应的声明支持，需继续查格式及流类型匹配。
  保存区间内导航事件与样本均为零，没有 ch4 START，不能用本轮验证导航播报。
- 输入追踪保存了 38 个 HID 报告，对应 38 条已发送 AA ch3 的语义事件。
  其中旋钮正向 18 条、反向 6 条，确认键 23 的按下/释放各 5 条，
  右方向键 22 的按下/释放各 2 条。没有下一首 87 或媒体 65537 的发送记录。
  两份 HID 描述符分别是触摸屏和旋钮/选择/返回/方向控制，未声明媒体换曲按键。
  现有日志不能确认实车物理下一首或 Media 是否经其他控制消息到达。
- 保存下来的整个启动周期截至 117.277s，末条仍为转码画面发送计数。
  未记录会话关闭、Screen socket 关闭、`RetransmissionsExceeded` 或正常关机。
  109.886s 车机请求过关键帧，随后仍继续发送画面。
  因为缺少 Media 的明确事件和退出时刻，不能建立 Media 与拆链的因果关系，
  也不能把上一轮重传超限直接套用到本轮。

本轮只取证及更新记录，未改板端程序或配置。现有输入追踪记录 HID 设备、长度和
解码数量，不保存报告原始字节；非 HID 控制消息的完整种类还依赖单独的
`AAC_IAP_LINK_TRACE`，本轮未见其启用，后续补诊断需考虑这些观测缺口。


#### 2026-12-30：按实车能力选择音频编码并修复控制拒绝后的退出

车主明确确认物理 Media 按下后车机立即断开 CarPlay，作为后续复现步骤。
本轮代码处理了两个已验证缺陷，Media 实车断开的内部原因仍待验证。

- `audio_policy::Output` 按输出能力选择流类型、编码与声道，BMW 现在选择
  MainHighAudio/Media AAC-LC 48 kHz stereo 和 AltAudio/Default Opus 48 kHz mono。
  输入仍为 AA PCM，由 catplay 编码。旧实验室 PCM 能力保持优先。
  能力表非空而没有可用输出时返回不支持，完全省略能力表的旧接收端保留 PCM 默认。
- 新的 AAC 端到端测试暴露 catplay 编码器保守的 `maxOutBufBytes` 大于 RTP 可用空间，
  导致编码器返回零消费、发送器报 Overflow 并关闭会话。新增
  `scripts/aac-rtp-buffer.patch`，仅在独立兼容构建副本应用。编码先写复用的 FDK
  暂存缓冲，再校验实际输出长度并拷入 RTP 载荷。vendor 原树保持原样。
- 控制消息处理后的 modesChanged 遇到 HTTP 拒绝码时记录错误并保留会话。
  真实传输错误仍结束会话。实验室回归使用 nowplaying: 请求后拒绝通告，确认
  媒体快捷键及随后下一首事件都送达，泵持续运行。这是代码风险修复，尚不能证明
  BMW 本轮确实发送了该请求或拒绝码。
- 音频或输入追踪开启时也记录非 HID 的 AirPlay 控制命令及参数，HID 增补原始字节。
  板端追加持久 `AAC_IAP_LINK_TRACE=1`，原音频、输入开关保留。

`cargo test --workspace` 通过。`cargo clippy -p airplay --all-targets` 完成，有既存警告。
`hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --test-audio` 验证
AAC-LC 与 Opus 两路真实 RTP 接收解码且峰值非零，SETUP 类型和编码逐项匹配。
此测试依赖临时兼容补丁，普通全仓测试会明确忽略它，须单独运行上述命令。
原生画幅构建仍使用 `--native-avc`。板上部署前旧程序和配置及服务状态保存于
`/var/backups/aac-bmw-dec30/`，工作室检查服务 active、enabled、NRestarts=0，
三项追踪环境变量生效，共享库依赖齐全。实车声音、下一首及 Media 断开待复测。

本轮最终部署程序 SHA-256 为 `eb87383ee86d6adca7b29ce19c5eb1c99d7fbb88afd4af2ae019191e749d786e`。


后续媒体协议工作待办（本轮尚未实现）

- 将 AA 媒体元数据映射到 CarPlay Now Playing，包括播放状态、曲名与进度。
- 打通 AA 音频焦点与 CarPlay 音频资源归属、播报压低和恢复，核查 BMW
  物理下一首及 Media 的实际控制消息。Media 按下触发断开已由车主确认，内部原因待定位。
- 跟踪 AA START 的实际音频配置，将采样率随事件传递；导航 16 kHz 到
  CarPlay 48 kHz 需要重采样。当前输出选择仅覆盖 48 kHz，44.1 kHz 尚未适配。
- 核查车机音频延迟声明、AA 时间戳与输出播放时间线，当前 SETUP 延迟固定 30 ms。
- 补全通话状态与通话音频、行驶中 UI 限制等控制语义。

提交前尝试的独立评审代理因配置模型不可用未能运行，本轮由主代理完成代码复核。
