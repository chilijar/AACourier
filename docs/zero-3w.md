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

板上集成时，先让 AP 和 TCP 监听就绪，再把已配对、已授权的 RFCOMM 流交给
`aahost::wireless::bootstrap`，并为整次交换设期限。与此同时，TCP 监听继续接收
手机连接；蓝牙返回成功只说明手机报告已入网。服务尚未接入 BlueZ，也还未实测
手机的版本协商、AP/STA 并发和断线重连。
