# 盒子侦察清单（adb recon + 供应商索取）

> 背景：供应商栈确认不计划支持 HUD，换栈锁定。recon 的目的不是逆向供应商协议栈（将被整体替换），
> 而是摸清**边界与接口**，回答换栈成本的三个问题。

## 换栈四问（recon 的靶心；目标车为无线 CarPlay，第 1 问降权，第 4 问升为第一优先）

1. **USB gadget 用户态通道**（有线场景，本目标车权重低）：iAP2 端点怎么暴露（FunctionFS？私有驱动？），能否保留内核 gadget 配置只换 daemon？
2. **AA 视频管线落点**：AA 解码视频落在哪（VirtualDisplay？SurfaceFlinger 层？）、谁编码、帧怎么流到 CarPlay daemon？盒子存在本机应用模式（高德车机版经 CarPlay 投屏），预测为"Android 内容 → 采集/编码 → 流"统一管线，AA 与本机共用，验证此预测。
3. **AA 宿主可分离性**：AA 宿主与 tx 栈是一体单包还是两个进程？换 tx 是否牵连 AA 宿主重做？
4. **无线手机角色会话的所有权**（第一优先）：对车的 BLE 配对/WiFi 客户端/会话由哪个进程哪一层持有？是独立 App（→ 纯 APK 替换可行）还是系统服务（→ priv-app/自建镜像）？现有黑盒在本车（无线 CarPlay）上能通主屏，说明它已实现这套，把它对车的 BLE/WiFi 行为抓下来当换栈后的基线参数。

## 第一类：平台与构建能力（决定能否刷自己的镜像）

```
getprop ro.build.* ro.board.platform ro.hardware ro.product.*
cat /proc/version /proc/cpuinfo /proc/meminfo
adb root 是否成功；/system 挂载可写性
getenforce（SELinux）
ls /system/etc/init/ /vendor/etc/init/（谁拉起核心服务）
ls /configfs/usb_gadget/ 或 /sys/class/usb_gadget
```

解锁：形态 A（实机刷自有构建）可行性、内核 gadget 能力、SEP 现状。

## 第二类：gadget 通道与进程拓扑

```
ps -A（所有常驻进程：AA 宿主、CarPlay daemon、编解码服务、启动器）
lsof / ls /dev/ffs* /dev/*ipod* /dev/*iap*（ffs 或私有节点）
dumpsys usb / dumpsys activity top
关键进程的 /proc/<pid>/maps（vendor .so 名字通常直接暴露供应商身份）
configfs gadget 目录的 functions（ffs、ncm）与描述符（VID/PID 是否仿 Apple 0x05AC）
logcat 抓一次完整连接过程（手机 AA 接入 → 车机 CarPlay 起来；若对车无线，BLE/WiFi 事件也在内）
启动器与本机应用模式：谁 owns 显示采集与编码（盒子本机 UI/高德车机版 → CarPlay 流的管线）
GPS：哪个 HAL/服务提供位置（本机导航模式需要）
```

解锁：换栈四问的 1/2/3/4。注意 ludwig-v 的 carlinkit 固件逆向仓库可参考同类盒子的 gadget 摆法与固件打包（若为本家或同源产品更省事）。

## 第三类：能力探测（不用 root，用 mock 车当间谍）

前置：mock 车搭好（见 verification.md §3/§6）。把黑盒接到 PC mock 车：

- 记录 Identify 声明与控制消息序列 = 已知良好基线
- 主动声明 RGI 组件 0x001E + recvmsgs → 观察黑盒反应（预期无，确认"栈没实现"）
- `/info` 塞双显示器 + altScreen → 观察是否开第二流（确认 altScreen 缺失层级）
- 采集会话建立时长、帧率基线

## 向供应商索取清单（NDA 范围内通常能给）

1. **USB gadget 用户态接口规格**：ffs 节点路径/私有驱动协议、端点分配、daemon 接管方式（省掉逆向成本最大的一块）
2. **AA 宿主与 tx 边界**：进程/模块划分、AA 解码视频的输出接口（决定换 tx 的重铺范围）
3. **Identify 行为基线**：与实车兼容的声明参数集，或一份实测抓包
4. **无线手机角色行为参数**：对车的 BLE 配对与 WiFi 接入细节（SSID/PSK 交换、P2P 还是 AP 模式、保活策略），作为换栈后照抄的基线
5. **（争取）原始 iAP2 控制消息注入/透传接口**：若有，可在供应商栈上先验证 RGI（数天出结果），换栈并行推进；没有则彻底死心

## 顺带收集

- 车型兼容表（产品今天实测通过的车清单）= RGI 判据测试的现成排期与优先级
- 现有性能基线（见 verification.md §7）

## 不需要挖的（控制 recon 成本）

- 协议本身（catplay + mib2q 文档全覆盖）
- 视频/音频编解码管线内部（RGI 阶段不碰，换栈时只认边界）
- 供应商 .so 内部实现（要替换它，不认内脏）

## 操作方式

盒子开网络 adb（开发者选项或 `adb tcpip 5555`）后，可从开发机直接 `adb connect <IP>:5555` 跑上述清单并汇总报告；或把命令打包成脚本本地执行后回收输出分析。
