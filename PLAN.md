# AACourier：在 CarPlay 车上运行 Android Auto 生态

> **项目代号 AACourier**（安卓世界往 CarPlay 世界送信的信使；中控屏画面是它送的第一类货，HUD 箭头是新增的一类）。
> **开源策略（2026-12-03 定案）：不签署任何协议，仓库完整开源，整仓 GPL-3.0**。
> 命名层次：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= **Courier**；RGI 消息族在注释/文档里的昵称 = **信件（letter）**。
> 旧目录名 carplay_pass_through 已废弃，见同名目录下的指向 README。
>
> **产品形态（2026-12-13 再收敛）：pi 类 Linux 开发板上的原生守护进程。**
> 同手机 APK 形态被 AA 18.1+ 的 head unit server uid 过滤封死（docs/
> wireless-protocol.md §8.14），工程目标同时转向 pi 板——APK 形态的三部分
> （`android/` 工程、`crates/android` JNI+Shizuku 中继、`experiments/
> wifi-probe`）已从仓库移除（git 历史 `d15a011` 及之前可找回），vendor
> 恢复上游原样。**下文 §1 架构图、§3 决策记录与 Phase 1/2 中的"手机
> 形态 / APK"表述均为历史记录**，现行计划见 §4「pi 板形态」。
>
> 历史定位（2026-12-03 路线收敛，已被上条取代）：手机 App 优先。用户的车只有 CarPlay（如 BMW MGU），手机上装 AACourier 后：
> 中控屏显示完整 AA 生态（所有 AA App、AA 启动器），HUD 出导航箭头（RGI）。无 root、无盒子、纯 APK。
> 盒子（既有 AA→CP 转接硬件）降为 Phase 3 回归形态（免安装/真无感部署），供应商栈与盒子完全旁路。

## 1. 目标架构（手机形态）

```
用户安卓手机（一台设备扮演全部角色，无 root）
├─ AA App 生态（amapilot + 所有 AA 应用，照常运行）
│      │ AA 协议，本机回环（AA App 在 5277 监听，我们是客户端）
│      ▼
├─ aa-host（本机 AA 宿主，扮演"车机"）
│    ├─ 渲染 AA 启动器/模板 UI → Surface/VirtualDisplay
│    ├─ 收 Trip/updateTrip（GAL 消息）→ RGI 数据源（正道，零跨设备）
│    └─ AA 音频通道（媒体/语音）本机接收
├─ courier（无线 iPhone 角色，catplay crates 基座）
│    ├─ BLE 扫描配对 → WiFi 客户端加入车机网络 → AirPlay/iAP2 会话
│    ├─ Identify 应答 + RGI 发送器（carplayd metadata crate 反向适配）
│    ├─ 视频流：采集 aa-host 渲染内容 → 一次 H.264 编码（AVCC+AES-CTR）
│    └─ 音频流：AA 音频 → AAC；车麦克风 → AA 语音上行
└─ 自启：车机经典蓝牙回连广播（ACTION_ACL_CONNECTED）→ BLE 扫描 → 全链路自动点亮
```

**关键机制事实（全部已验证/实证）：**

| 机制 | 结论 | 依据 |
|---|---|---|
| 5277 连接方向 | **AA App 是 TCP 服务端**（监听 localhost:5277），车机端是客户端；DHU 经 adb forward 连入 | 用户既有抓包链路（AGENTS.md：python 代理夹在 adb forward 与 DHU 间，5277→5278） |
| AA App 监听常驻性 | 无线调试开关开一次即常驻，连 DHU 无需每次配置 | 用户 DHU 日常实证 |
| AA App 车内自唤醒 | 车机隐藏 AA 入口时，AA App 检测到车机蓝牙即自动弹出"尝试连接"（= 苏醒找车机） | 实车观察；接入我们后弹窗消失，成为成功指示灯 |
| 我方自启 | 车机经典蓝牙自动回连触发（标准系统广播）；routine（Bixby/小米自动任务）作备选保险 | 标准安卓能力，零配置 |
| 射频 | AA 走本机回环不占射频；WiFi 只连车；无双角色冲突 | 架构性质 |
| 权限 | 纯用户态：BLE 客户端、WiFi 客户端、loopback socket、前台服务；INTERNET 等普通权限 | 逐项核对，无 root |
| 消费者门槛 | AA 无线调试开关需一次性引导设置（隐藏开关）；真无感属盒子形态（Phase 3） | 已知产品化问题 |

## 2. 核心结论（调研已完成，2026-12）

1. **数据源侧已就绪**。amapilot 的 `NavigationManager.updateTrip(Trip)`（元数据）与 Cluster Display API（仪表自绘视频）都已在 DHU 2.1 上实证，见 `~/map_on_android_auto/AGENTS.md`。手机形态下数据源为**本机 aa-host 直达 Trip**，比一切跨设备方案干净。
2. **CarPlay 侧协议无未知数**。RGI（iAP2 0x5200~0x5204）与 altScreen（stream 111）均有公开、反编译级的协议文档与可 fork 的开源实现。
3. **车端约束已在目标车上解除（判据收官，2026-12-03）**。BMW MGU：真 iPhone 无线 CarPlay 下 HUD 出箭头（Apple Maps 与高德 iOS 均亮）→ 原生消费 RGI、不挑内容源、无线承载无障碍；盒子（供应商栈）无箭头 → 缺口在发送端。原生 RGI 消费者在公开车型里仍稀少，兼容矩阵广度问题保留（量产视角）。
4. **手机可完整扮演无线 iPhone 角色**（无 root 纯 APK），且可同时承担 AA 宿主角色（5277 本机回环），因此**整个盒子软件栈可搬进手机，外部依赖（供应商/盒子硬件/recon）全部清零**。
5. **RGI 通路硬件零增量**。消息走已有会话，量级几百字节。不需要 MFi 芯片（手机侧无 MFi 义务，认证是车机配件侧向手机证明自己）。
6. 顺带收益：CarPlay 会话车→手机方向自带 NMEA 定位（含航位推算、中国 CNMEAProvider）、轮速、续航、外温、NowPlaying 元数据，可反向利用。
7. **产品叙事**：CarPlay-only 车的安卓用户今天每次上车被"尝试连接 AA"弹窗骚扰——AACourier 让这个弹窗变成真的。

## 3. 路线决策记录

| 决策点 | 结论 | 依据 |
|---|---|---|
| HUD 机制 | RGI 元数据通路（0x5201/0x5202/0x5204），车机自绘 | mib2q/ftojke 实证；纯语义无图片、无证书校验、第三方 App 可用 |
| 仪表机制（延后） | altScreen stream 111 视频通路 | 2019 年起协议内；Polestar 实证车端原生；按 Phase 4 评估 |
| CarPlay Ultra | 不做 | 2026-11 仅 Aston Martin 交付；模拟成本不成比例 |
| 部署形态 | **手机 App 优先（2026-12-03 收敛）**：零外部依赖、无 root、开发迭代快；盒子为 Phase 3 回归形态（免安装 + 本机应用模式 + AA 全 App 转接），同一代码库两种部署 | 跳过盒子后 recon/供应商/换栈/红线风险全部消失；AA 宿主的传输层做成抽象（本机 5277 vs 标准 BLE/WiFi 发现）覆盖两种形态 |
| 代码来源 | **单一 Rust 公开仓（完整开源，整仓 GPL-3.0）**：catplay crates 为基座（iAP2/AirPlay/FairPlay/USB/BT，无线手机角色与视频/音频流）+ carplayd `carplay-metadata` crate（RGI TLV，公有领域）+ 自研（aa-host、映射层、采集编码、安卓集成）；cargo-ndk 编译 | 许可证核查定论见 references.md；45clouds 系（Apple SDK 泄漏）禁用 |
| AA 宿主实现 | 自研（OpenAuto 系参照，GPL 兼容）；用户对 GAL 协议消息的 DHU 级熟悉度为最强底牌 | 手机形态必需（AA App 需要一个车机端连入） |
| 数据源 | **本机 aa-host 的 Trip 通道为正道**；amapilot 旁路推送与高德车机版广播保留为盒子的本机模式/备选 | DHU 实证消息齐全；同机零延迟 |
| 无线通路 | **经典蓝牙 RFCOMM（2026-12-03 修正，非 BLE）**：EIR 发现 → RFCOMM 19 → iAP2 识别 → 0x5702/0x5703 WiFi 凭据交接 → WiFi → AirPlay RTSP（iAP2 控制会话隧道其内） | catplay 实现（与真 iPhone 互操作）；详见 docs/wireless-protocol.md |
| 商用许可 | 逐仓核查完成（2026-12-03） | references.md 顶部表格：carplayd 公有领域；mib2q GPL（可吸收，本仓 GPL）；catplay 无 LICENSE（按开源使用）；ftojke 禁商用；45clouds 禁用 |

## 4. 阶段计划

### Phase 0：判据测试 ✅ 已收官（2026-12-03）

| 判据项 | 结论 |
|---|---|
| HUD 出箭头/路名/距离（Apple Maps） | ✓ 车机原生消费 RGI |
| HUD 出箭头（高德 iOS，第三方源） | ✓ 车机不校验内容源，自定义 SourceName 可用 |
| 连接方式 | 无线 CarPlay → RGI 过无线承载在本车实证 |
| 盒子（AA→CP）HUD | 无箭头 → 缺口在发送端（已旁路，盒子形态回归时再议） |
| 目标车 | BMW MGU 世代（无线 CarPlay） |

附带定论：高德 iOS 的"瘦字段集"（junctionType=0、无角度）在本车可渲染 → 发送器首版按高德同款字段集实现（最小合法集），见 rgi-protocol.md §9。

### Phase 1：Courier 最小实现 + 实车点亮（当前阶段）

**里程碑阶梯（实车邮递员实验，逐级加量）：**

| 级 | 发什么 | 证明什么 |
|---|---|---|
| 1a | 硬编码一条固定信件（"300 米后左转"） | 信封全通：无线配对、会话、Identify、0x5200 应答、消息格式、车机渲染 → **HUD 亮第一个箭头** |
| 1b | 脚本化假导航（距离倒数 + 几次转弯 + 到达） | 状态机、更新节奏、车机对消息序列的接受度 |
| 1c | 本机 aa-host 连 5277 收 amapilot Trip → RGI | 真数据上 HUD，数据管道全通 |

载体：开发手机装 Courier APK（无线 iPhone 角色 + RGI 发送器）。**1a/1b 不需要 aa-host（数据内置），1c 起 aa-host 上机。**

**首次连接设计（2026-12-03 补充）：**

一次性事件链（打包成 App 内"首次设置向导"）：装 APK 授权 → 开 AA 无线调试开关 → AA App 首连确认 → 车机侧 CarPlay 配对确认（与真 iPhone 首配同款负担）→ 电池优化白名单。之后每次上车全自动（BT 回连广播 → BLE → 会话 → 5277）。

首次连接实测项：
1. ~~BMW 第二设备纯无线添加~~ **已实证可行（2026-12-03）**：车机隐藏 AA 入口、真 iPhone 已配对在先，我们的手机作为第二设备走无线添加路径成立
2. WiFi specifier 系统弹窗的静默复连行为（一次批准后是否静默；不静默则 dev 期手动连一次兜底）

工程配套：BLE 配对状态机必须覆盖 **first-pair 与 reconnect 两条路径**（mock 车上双路径测试）；多设备共存 UX——真 iPhone 与我方手机同车时引导用户在车机端忽略 iPhone。

配套（并行推进）：
- L0：RGI 编码器 + 对拍（carplayd `carplay-metadata` crate 反向适配 + mib2q fixture 语义对拍）
- L1：mock 车（carplayd 为基座，已含 RGI 订阅/解析，delta 见 mock-car-design.md §2）：可配置容量、补 0x5203/0x5204、断言模式、HUD 窗口升级
- 无线手机角色开发：先在 mock 车（有线/回环/TCP 模式）上练 iAP2+AirPlay，最后一公里再上 BLE 无线

### Phase 2：AA 生态上车（产品主体）

- **aa-host 上手机**：AA 宿主实现（OpenAuto 系参照）连 127.0.0.1:5277；渲染 AA 启动器/模板 UI
- **主屏视频**：先做"HUD-only 简卡模式"（主屏投一张极简卡片"导航中·剩余 xx"，工程量极小价值已成立）→ 后做完整 AA UI 投屏（采集 → 一次编码 → Courier 视频流）
  - [x] **AA→CarPlay 视频转发通路（2026-12-04 lab 闭环）**：aahost ch2
        （Annex-B 原生形态）→ `video_pipeline` 事件 → `VideoPump`（catplay
        `setup_screen`/`push_avcc_config`/`push_frame`，零转码）→ 车机屏幕。
        合并泵 `run_full`（信件+视频同一 AirPlay 会话，真车形态）+ 三级测试
        （单测/`video_replay`/`full_replay` 端到端）+ demo 接线（`AAVIDEO=0`
        可关）。**注意这是转发通路**——"采集 → 一次编码"（AA 渲染替代方案）
        仍按原计划另议
- **音频全链路**：AA 音频本机收 → AAC → CarPlay 流；车麦克风 → AA 语音上行（参照 carplayd 三通道音频 media/ducking/swap 与 docs/16）
  - [x] **下行通路（2026-12-05 lab 闭环）**：SDR 声明即 PCM → 零转码直投
        （ch4 媒体 MainAudio/ch5 导航 AltAudio 双流，AudioRecorder 环机制）。
        `audio_replay` 端到端。上行（车麦克风→AA）与 AAC 压缩形态待后续
- **触摸回传**：车机屏输入 → aa-host → AA App
  - [x] **HID 反向通路（2026-12-05 lab+live 闭环）**：CarPlay 输入承载是
        HID（触摸 5B 绝对坐标/dpad 1B 用法码）→ `airplay::input` 解码 →
        `aahost::input` ch3 编码（TouchEvent/KeyEvent 双族）→ AA App。
        labcar 注入 API + demo AAHIDFILE 全链路；实测 4 报文精确到达。
        真车待办：读 hidDescriptor 动态适配、多点触摸、touchpad 相对量
- **自启链落地**：BT 广播触发 + routine 备选；"弹窗消失 = 成功"指示
- CI：L0/L1/L2（Trip 回放 → 映射 → 编码 → 解析对拍全管道）+ **L2 视频回放**
  （`video_replay`/`full_replay`，真机 fixture，零模拟器依赖）+ L2 音频回放
  （`audio_replay`）+ L2 输入回放（`input_replay`）
- [x] **后台桥服务 + 开机零点击链（2026-12-05）**：AaBridgeService
        （FGS——锁屏/切走/划掉不断流，通知态 + 停止动作 + 终态自清理）；
        BOOT_COMPLETED → 就绪服务（FGS 直启 + 通知兜底）→ server 起
        → 自动开桥（模拟器实测全链，仅 UDP 回程环境限制）；JNI native
        声明改 static（跨类复用）
- [x] **W2-lite 自动入网 + mDNS 发现（2026-12-05）**：SSID/PSK 配一次
        （WifiNetworkSuggestion 一次授权——进范围自动连）+ scanCars JNI
        （mDNS 发现直填地址、空地址自动扫）。W1 BLE 协商（0x5703 全零
        配置）仍待——iAP2/BLE 传输层是主要缺口（协议侧 0x5702/0x5703
        已在 iap2::wifi）
- **决策（2026-12-05 真机实证后）**：AA 18.1+ 对 head unit server 加了
      uid 过滤（app 连本机 5277 被静默丢弃）——**同手机 App 形态在
      18.1+ 被封死**。主路径转盒子形态（Phase 3 提前）；备选 = 用户锁
      AA 17.8（Play 关自动更新）。真机验证资产：aahost 对 18.1 握手 ✓、
      桥/JNI/AirPlay/屏幕流 SETUP ✓、开机链/BT 触发/无障碍自动化 ✓
      （全部在 S22/Android 16 实测）。详见 docs §8.14
- [x] **APK 交付（2026-12-05）**：`android/`（JNI cdylib + 单 Activity，
  `build-apk.sh` 一键）——手机直装连真车（v2 手动 IP 形态）。aahost 连
  本机 AA App，AirPlay 连车机，配对落盘。模拟器冒烟到 UDP 回程被
  双层 NAT 拒（环境限制，真车不适用）

### pi 板形态 · 第一步：AA 无感建链 + 接收 ✅（2026-12-13，模拟器真机链路验收）

**交付**：`cargo run --bin aacourier`（`crates/aacourier`）——pi 板上的原生
守护进程。无参数即连模拟器并自动完成全部前置动作。

| 能力 | 实现 | 真机验证（模拟器 AA 17.8，2026-12-13） |
|---|---|---|
| 无感建链 | `aahost::link`：adb 形态自动 `adb root` → 服务 intent 拉起 head unit server → 端口转发 → 握手；首连授权页自动点 Continue；握手失败或协议级结束时回收对端（force-stop + 重启）后重试；指数退避重连 | 冷启动（非 root、server 未运行）一次走通；会话中手机 AA 进程被杀 → 1s 后自动恢复；裸连接占死连接槽 → 10s 超时后自动回收并恢复 |
| 常驻运行 | 会话主动保活（每秒明文 ping）+ 停滞看门狗；有界日志与错误列表；静默模式 | 静屏 14–30s 不误判；ping 应答约 1 次/秒 |
| 接收：视频 | ch2 → Annex-B 落盘 | 落盘文件可完整解码（ffplay 可播） |
| 接收：音频 | ch5 媒体音乐 / ch4 导航播报 → PCM 落盘 | 浏览器播放的音乐持续到达（主频可辨）；导航播报 422 事件 |
| 接收：导航 | ch6 → Trip→RGI 映射 → 信件日志 | 真实导航 41 封：机动更新（0x5202+0x5201）+ 距离倒数 |
| 车机输入 | `--input-file` 注入车机按键/触摸 → ch3 | 车机"媒体""导航"键切换应用；播放/暂停/上一曲/下一曲控制手机上的音乐；音量键改变手机媒体音量；搜索键打开 AA 语音搜索 |
| CarPlay 按键翻译 | `aahost::input::HID_KEYS`（媒体/音量/语音/导航/文字输入）+ HID 解码器三种报文形态 | 全表有对拍测试；实验室全链路含媒体键 |

**顺带更正的协议认知**（详见 docs/wireless-protocol.md §8.15）：
- 保活 ping 由车机发起，手机不主动 ping；"一段时间没有入站帧"不能判存活。
- 音频通道语义此前标反：ch4 是导航播报、ch5 才是媒体音乐。
- 侧载应用要出现在车机桌面，车机须声明开发者身份（`Google / Desktop Head Unit`）。
  Head Unit`）。

**未做 / 留待后续**：
- pi 板上的真实建链承载（蓝牙 + WiFi 引导或 USB 配件模式）——模拟器无法
  验证，按决定先做可验证部分；传输层已留好 `tcp` / `listen` 两个形态。
- 在真实的 aarch64 板子上运行（交叉编译与本机模拟运行已通过）。
- CarPlay 第二步第二段：把四路出口接到 AirPlay 会话（接入点就是守护进程挂的
  同一组会话出口）；车机 `/info` 的音频流格式协商；`requestSiri` → AA 语音。

### pi 板形态 · 第二步第一段：CarPlay 连线 ✅（2026-12-13，实验室车机验证）

**交付**：`cargo run --bin aacourier -- --car <车机 ip:port>`（或 `--car auto`）。
守护进程在 AA 侧之外另起一条线程，以手机角色连车机：建立 AirPlay 会话，
再完成 iAP2 控制隧道的握手（识别、认证）。**这一段只连接，不向车机发送
任何媒体或信件**；车机侧代码（labcar / testcar / refcar / 接收 rig）没有改动。

| 能力 | 实现 | 验证（实验室车机 = catplay rx 全真实现，回环 TCP） |
|---|---|---|
| 建立会话 | `aacourier::carlink`：定位车机 → 打开配对记录 → `airplay::client::connect`（明文 SETUP → 被拒则 `/pair-setup` → `/info` → 事件 / 保活通道） | 连上后 `/info` 的厂商 / 型号端到端往返 |
| 配对记录 | `--car-pairing <file>`：本机身份与已配对车机落盘；地址 → 车机身份另记 `<file>.cars` 备忘 | 预配对的"强制配对"车机：明文 SETUP 会被 403 拒，带身份的 `/pair-verify` 连上 |
| iAP2 握手 | `airplay::tunnel::run_idle`：与信件隧道同一套引擎，只握手不投递（车机在会话建立后立刻发起握手，不应答会一直重发） | 车机侧识别、认证、订阅全部发生；收到的信件数为 0 |
| 会话保持 | 等 catplay 的会话关闭事件（对端消失时命令队列不会报关闭） | — |
| 断线重连 | 关闭后退避重连（2s 起倍增，封顶 30s），连上即复位并重新握手 | 车机关闭 → 进入等待 → 车机同地址回来 → 自动重连 |

真实进程冒烟（`labcar-demo` + `aacourier --car`，40 秒）：连上并握手 → 杀掉
车机 → 立即察觉，按 2s / 4s 退避重试 → 车机回来 → 自动重连并重新握手 →
退出统计"车机会话 2"。

**未验证**：真实车机。首次配对后的重连、只握手不发媒体的车机会话是否被
车机断开，都要上车才知道；`--car auto` 的 mDNS 发现在 WSL2 NAT 下无法验证。

### pi 板形态 · 三条通道确认 + 第二步第二段（转发）✅（2026-12-13）

CarPlay 侧有三条通道：中控屏、仪表（cluster）、HUD。先在模拟器上逐条确认
Android Auto 能否把数据送到本机，再把它们接到车机会话上。

| 通道 | AA → 本机 | 本机 → 车机 |
|---|---|---|
| 中控屏 | 能：800x480 H.264 画面 | 能：`--car-forward` 后进屏幕流（实验室车机收到帧，配置 800x480） |
| 仪表 | 能：向手机声明仪表显示屏后，手机单独推一路画面（地图 + 路线 + 车标），分辨率按声明来。须在 Setup 后主动给这块屏发视频焦点，否则 0 帧 | 能：车机有第二块屏并启用 `altScreen` 时，`--car-forward` 把它送到 stream 111；仪表屏的声明默认跟随车机（车机后连上时手机会话重建一次，实测 2.6s） |
| HUD | 部分：转向类型、路名、提示文字、距离、时间都能收到；**车道不在手机发来的数据里**（App 的行程里有，AA 17.8 没有转发，原因未定位） | 能：导航信件经 iAP2 控制隧道送达（实验室车机收到） |

同批接入的还有声音（媒体音乐 / 导航播报 → 两路音频流）与车机按键、触摸的回传。

**交付**：`cargo run --bin aacourier -- --car <车机 ip:port> --car-forward`。
数据经 `aacourier::forward`（AA 侧出口与车机会话之间的桥）送到车机会话上的
转发泵（`airplay::tunnel::run_full`，与实验室 demo 用的是同一个泵）。车机侧
代码没有改动。

**已知限制**：转发遇到慢车机时会丢弃事件（通道容量 64，满了即丢）；转发泵
正常收尾（车机停订导航信件）时在同一会话内重新握手继续，一个会话最多 5 次；
以上都只在实验室车机上验证过。

**车机比手机晚连上时也有画面**：手机的编码配置和关键帧只在画面流开始时发
一次，中途接入的车机本来等不到。桥现在会留存编码配置并补发给新的车机会话，
再请手机补发关键帧（把画面焦点先撤销再重新授予）。手机一侧在模拟器上验证，
车机一侧在实验室车机上按这个顺序验证（docs/wireless-protocol.md §8.16）。

**仪表画面也接到了 CarPlay**：车机有仪表显示屏（`/info` 里第二块屏，且启用
`altScreen`）时，车机会话上另起一个转发泵把仪表画面送到 stream 111；编码配置
的留存和关键帧的补发与主屏同一套办法。模拟器上的真实 AA 加实验室车机（声明
一块 800x480 仪表屏）验证：车机侧主屏与仪表屏各收到约 1600 帧、各 1 个关键帧
（docs/wireless-protocol.md §8.17）。仪表屏的声明默认跟随车机：手机先连上而车机
后报告有仪表屏时，手机会话重建一次再转发；分辨率在 AA 的固定几档里按车机仪表屏
的尺寸挑（实测车机报告 1440x540，手机按 1280x720 出图）。

### Phase 3（回归）：盒子形态

同一代码库装进盒子（catplay 的 Dongle 部署路径）：AA 宿主换标准 BLE/WiFi 发现（传输抽象的另一实现）、加本机应用模式（高德车机版）、AA 全 App 转接（盒子差异化：服务所有 AA 用户而非仅 amapilot 用户）。届时启用：
- docs/box-recon.md（盒子侦察清单）
- §0 红线（对供应商栈的功能对等门槛 + 双栈回退，见 git 历史本文档旧版与 verification.md §7 基线清单）

### Phase 4（延后）：altScreen 仪表视频

第二路 H.264 编解码 + AA cluster 显示声明 + stream 111，依赖车型支持面评估。

## 5. 风险登记

| # | 风险 | 等级 | 状态/缓解 |
|---|---|---|---|
| 1 | 目标车原生 RGI 支持面窄 | ~~高~~ 低 | 已解除（目标车）；量产兼容矩阵广度保留 |
| 2 | 无线 CarPlay 下 RGI 行为未实证 | ~~中~~ 低 | 已解除：真 iPhone 无线实证 |
| 3 | 消息时序/窗口语义踩坑（0x5204 先于 0x5201、burst 语义、容量截断） | 中 | mib2q 文档 + carplayd docs/17 记录了行为；mock 断言覆盖 |
| 4 | 无线手机角色工程量（经典蓝牙 RFCOMM 发现/连接 + WiFi 入网 + AirPlay 会话与控制隧道；含 first-pair 与 reconnect 双路径） | 中 | catplay bluetooth/carplay/fairplay/bonjour crates 参照；无线配对面（0x5702/0x5703）已实现并实验室闭环；首配路径已实证可行；W1-W4 分块见 docs/wireless-protocol.md §5 |
| 5 | AA 无线调试开关的消费者门槛 | 中 | 一次性引导设置 + routine 辅助；真无感属 Phase 3 盒子形态；种子用户阶段可接受 |
| 5b | 首次连接的杂项摩擦（权限弹窗、specifier 静默性、多设备选择） | 中→低（部分实证） | **specifier 实测（模拟器 AOSP 34，2026-12-03，experiments/wifi-probe/）**：批准绑定请求生命周期——进程重启/网络丢失后重发需再批准；后台发起被秒拒（须前台上下文）；同进程存活请求内免弹窗。缓解梯子：Suggestion 通道（一次性批准跨重启，真机待测）→ 开发期手动连 → 盒子形态彻底解决。真机待测：Suggestion 无互联网网络行为、FGS 前台资格、网络重现静默重匹配、ROM 差异 |
| 6 | AA App 行为随版本漂移（5277 通道、调试开关位置） | 中 | 用户有 DHU 级协议熟悉度可快速适配；AA App 版本矩阵纳入 CI 关注 |
| 7 | ~~盒子换栈红线~~ | ~~中~~ 挂起 | 盒子形态已旁路；Phase 3 回归时重新启用（对等门槛/双栈/灰度） |
| 8 | catplay 无 LICENSE | 低 | 决策已定：完整开源按开源使用；残余模糊已知悉（references.md） |

## 6. 当前待办

- [x] Phase 0 判据测试收官（2026-12-03）
- [x] 开源策略定案（不签协议、完整开源、整仓 GPL-3.0）
- [x] 部署形态收敛：手机 App 优先，盒子降为 Phase 3（2026-12-03）
- [x] 5277 方向/常驻性/自唤醒三项机制确认（2026-12-03）
- [x] Phase 1a 工程主体（2026-12-03 完成，仓库 137 项测试全绿）：rgi 信件编码 →
      iap2 链路/会话/识别握手/无线配对面 → testcar/courier TCP 双进程 wire 级闭环 →
      refcar（carplayd 参照）对拍通过 → catplay 全树 vendor（W3 基座）→
      **W3 主体接线（2026-12-03 完成）**：crates/airplay 从骨架到会跑——
      AirPlayTransmitterBootstrap 全引导在回环实验室闭环（TCP → 初始 SETUP →
      /info → 事件/keep-alive 通道，双进程 demo `labcar-demo` + `courier-air-demo`）；
      预配对快路径 `/pair-verify` + ChaCha 加密会话实测通过；强制配对升级路径
      （403 → SRP `/pair-setup` 双侧落库）真实执行、卡 catplay rx 会话锁（453），
      已固化为回归测试。附带协议事实修正：`/auth-setup`（MFiSAP）从未被车机强制
      （catplay tx 注释实证），现代车机（v280+）的真实门槛是 `/pair-setup`——
      "FairPlay 首段"本仓语境 = 配对段。发现 catplay `Proxy::shutdown` 的
      abort→unwrap 恐慌 bug（demo/测试用 drop 收尾绕开，零 vendor 改动原则）。
- [x] **W4 主体接线（2026-12-04 完成）：RGI 信件过 AirPlay 控制隧道实验室闭环**——
      `crates/airplay/src/tunnel.rs`：车侧 `open_iap2` 返回 `CarCsmSession`（识别声明
      含 RGI 组件与容量、认证宽放、0x5200 订阅、信件语义校验、0x5203 停订）；手机侧
      `run_tunnel` 泵（`pop_command` ↔ `IApSendMessage` ↔ catplay `AsyncClient`
      server=true，识别/认证应答 + 固定信件投递）。全链：AirPlay 会话 → iAP2 链路
      （车机发起 DETECT/SYN）→ 识别 → 认证 → 订阅 → 信件（0x5202→0x5204→0x5201）
      → 车侧 26 项 TLV 语义校验全过 → 停订。三项实测发现（详见
      docs/wireless-protocol.md §7）：① catplay CSM 注册表内建整个 RGI 族的类型
      （进站 typed / 出站 unknown 双形态，已归一化）；② catplay mpsc 是"缓存槽"
      语义（take() 只吐 sleep() 预取项——泵必须 select 上 drain.sleep()，这是首版
      卡死根因）；③ **iAP2 TLV 字符串为 NUL 终止**（三源实证：catplay 编码补
      NUL、carplayd 解码容忍去 NUL、Apple 规格明示）——我们的 rgi 编码器此前
      裸写无 NUL，是 W4 暴露的真实线格式 bug，已修（`push_utf8` 补 NUL +
      `utf8_lossy` 容错解码，全链解析器同步更新）。
- [x] **Phase 1b 完成（2026-12-04）：假导航回放过 AirPlay 隧道**——
      `crates/rgi/src/script.rs`（`fake_route`：距离倒数 + 两次转弯 + 到达，13 步
      17 消息，节奏参数化）+ `tunnel::run_script`（泵驱动脚本投递：订阅触发起播、
      到点续发、`handle.send` 走链路流控通路）；车侧 `CarTunnelMode::Sequence`
      （逐消息结构校验 + 序列级状态机校验：首信 RouteSet/末信 Arrived、距离段内
      非递增、机动列表 [0]→[1] 推进恰一次、机动状态段内单调、线序 0x5204 先于
      0x5201、burst/车道窗口形态计数）。验证了状态机、更新节奏、车机对消息序列
      的接受度三件事（测试 + replay 模式双进程 demo 全通）。附带修复：labcar-demo
      完成条件从"info_served"改为"隧道停订"（长脚本回放被提前关停的 bug）。
- [x] WifiNetworkSpecifier 弹窗行为实测（experiments/wifi-probe/RESULTS.md）
- [x] 无线架构事实修正：经典蓝牙 RFCOMM（非 BLE）+ 0x5702/0x5703 凭据交接
      （docs/wireless-protocol.md）

- [x] **Phase 1c 完成（2026-12-04）：真数据上"车"全链闭环**——amapilot 导航
      （AA Trip）→ aahost（ch6 解码 + Trip→RGI 映射）→ AirPlay 隧道
      （run_live 泵）→ labcar 车侧 Live 校验：8 封真数据信件全过
      （courier-live-demo 三角色合体）。验收路径上的三项协议突破：
      帧类型路由（CONTROL 仅限 ChannelOpenResponse）、首连授权链、
      主动视频焦点宣告（docs/wireless-protocol.md §8.2-8.6）。

**pi 板形态续点（按优先序）：**

**2026-12-23 台架续点：按以下顺序验收。**

1. **Zero 3W 配置已固化，完成板端重启验证。** 保留有线 SSH、独立配对以及安装前备份。
   S25 和已运行的 ChairPlay 在板端重启后自动连回，约 41 秒送出首帧；整套断电冷启动和实车仍待验。
   已启用 `--native-avc` 版本、共享 Wi-Fi 单热点策略和 DMC 服务收尾。S25 台架基线：
   HEVC 4K → MPP 硬解 → 显式 NV12 裁剪 → 2732×794 整帧 x264（4 线程、QP 23、GOP 20、
   **3 帧**）；投影期间 DMC 下限 780 MHz，退出恢复原值，CPU 保持 ondemand、408 MHz 下限。
   已关闭临时逐帧诊断、移除旧音频调试覆盖；ChairPlay 音乐 120 ms 仅是此前的接收端实验。
   验收断电再上电后自动回连、主屏、音乐/导航音、触摸/旋钮、掉线回收及温度。
2. **继续 AltScreen 双屏验收。** ChairPlay 1440×540 已收到 AA 的 1280×720 仪表画面；
   主屏花屏后修复了 AA 的跨通道分片重组，当前已重新开启双屏。后续重点核对地图转场、
   双屏关键帧同时到达及对音乐的影响；AA 显示重配后自动召回仍待修。
3. **随后做 HUD 导航数据发送。** 核对 0x5200 订阅、完整路线首封、机动/距离增量、到达
   和 0x5203 停订，验证中途接入与恢复；单独记录 BMW 仪表/HUD 实际显示及车道数据缺口。
4. **补齐语音和电话验收。** Music、Maps、Phone 应用跳转和语音助手唤起均已在 S25 →
   ChairPlay 验证；麦克风上行已部署并收到板端 PCM，下一步验证真人识别、双向通话和退出
   后媒体恢复。密闭台架采样仍需区分部署前后两段。

下列为阶段记录和后续验收清单：
- [x] 第二步第一段：CarPlay 连线——守护进程以手机角色连车机，建立 AirPlay
      会话并完成 iAP2 握手，配对记录落盘，断线重连（2026-12-13，实验室
      车机验证；只连接，不发送媒体和信件）
- [x] 第二步第二段（一部分）：主屏画面、声音、导航信件经车机会话送出，
      车机按键回传手机（2026-12-13，实验室车机验证）
- [x] 仪表显示屏的画面送到 CarPlay 的第二路屏幕（2026-12-13，实验室车机加了一块
      800x480 仪表屏后验证；BMW 已启用 AltScreen，实际仪表画面待确认）
- [x] 车机在导航进行中接入时先收到一封完整的路线信件（2026-12-13，实验室车机 +
      模拟器验证；真车未验证）
- [ ] HUD 的车道指引：手机发来的导航数据不含车道，原因待查
- [x] Zero 3W 的 systemd 服务、安装布局与只读根目录设计（见 [部署文档](docs/zero-3w.md)）
- [x] 无线 AA 的 RFCOMM 凭据交换与字节序列测试（按 aa-proxy-rs 的引导顺序）
- [x] Zero 3W 板载蓝牙 + 5 GHz AP → S25 无线 AA → 同板实验室车机双屏、音频及导航信件（2026-12-18）
- [x] 手机与车机角色隔离、已知 HomeKit 身份优先选车、错密钥和明文降级回归（2026-12-18）
- [x] 单网卡共享 Wi-Fi：DiPlay 台架触摸回传；BMW MGU-43 实车 iAP2 交付凭据、Bonjour
      邀请、H.264 1920×558 主屏和旋钮（[实车记录](docs/zero-3w.md#bmw-mgu-43-实车记录阶段性)）
- [x] HEVC / H.264 自动协商、无转码宽屏适配、启动失败降档与设备组合偏好；
      S22 USB → 实验室车机验证 2732×794，Zero 3W 台架验证副屏隔离与降档
- [x] 共享模式按投影状态控制蓝牙可发现性；明确退出时暂停主动召回 30 秒（板上模拟验证）
- [ ] BMW 先隔离副屏，确认 HEVC 协商、实际解码、停订后主屏稳定性，再核对仪表、触摸、音频和 HUD
- [ ] S22/S25 无线退出时核对 `ByeByeRequest` 原因和 30 秒换机窗口；复测共享模式断电冷启动
- [ ] 评估双网卡独立 STA 接入及双端同时工作；制作并校验整卡镜像后再调整分区与只读根
- [x] S25 真机 AV 流控修正、媒体和仪表均越过 8192 边界，软件重启后 25.29 s 自动建立 AA 会话
- [x] S22/S25 双机配对、投影期间不抢占、用户选择后的双向接棒及最近投影者落盘；
      首配限时服务只需手机确认（见 [部署文档](docs/zero-3w.md)）
- [ ] [上电自动连接与换机](docs/zero-3w.md)：持久化车档案与手机绑定，开机启动 Courier，
      两端独立重连；验证蓝牙可连接状态、车侧唤醒、先后到达、断电恢复和长时投影
- [ ] 车机先连、手机未连时，在 CarPlay 主屏显示 Android Auto 首配引导：只显示手机
      蓝牙列表里实际看到的设备名（例如 `AACourier-7A2C`），使用与 BlueZ 一致的名称，
      不显示完整蓝牙地址。盒子进入可发现、可配对状态后才提示用户搜索。首版采用
      预编码 H.264 引导图；收到手机的 SPS/PPS 和首个 IDR 后，在同一车机会话切换到
      AA 画面。实验室与实车分别验证等待页显示及切换，尤其是两者编码配置切换时。
- [x] aarch64 交叉编译检查（openssl vendored + zig 作交叉 C 工具链；全仓测试编译成
      aarch64 后经 qemu 用户态模拟全部通过——`scripts/cross-aarch64.sh`）。Zero 3W 已原生运行守护进程与选定集成测试
- [x] 性能预算（2026-12-13，x86 主屏导航 + 音乐转发实测：单核 2.7%、内存约 15 MB；估算
      Zero 3W 上约占一个核的两成，详见 docs/wireless-protocol.md §8.20）。板上持续高码率和温升待测

**历史续点（手机形态时期，仍适用的保留）：**
- [ ] 1c 真车收尾（**准备已就绪 2026-12-04，等实车窗口**）：courier-live-demo
      `--car <ip:port>`（手动）与 `--car auto`（mDNS 发现，真机网络形态）+
      runbook（docs/real-car.md：五层判据/风险预案/记录要求——首配 PIN/
      iAP2 通道/容量 profile 均有预案）。剩余执行项：上车跑 runbook →
      真车 Identify 原始声明（第一手 RGI profile 反哺 mock）→ HUD 人眼判据
- [x] **aahost SDR 换我方构造（2026-12-04 完成）**——AASDR=ours（9 服务
      逐字段对齐 DHU 实抓 + 身份 AACourier），真机 A/B 验收两形态均被
      AA 17.8 完全接受（含 courier-live-demo 全链）；DHU 623B 重放降级为
      A/B 对照基线。剩余 aahost 收尾项（低优先）：DHU 主动 PING 保活
      实现与音频 CONFIG 变体（max_unacked=130/indices[0,1]）——均已
      记录 wireless-protocol.md §8.2
- [ ] W1 经典蓝牙传输（安卓平台 API，接现有会话层）
- [ ] W2 WiFi 入网（specifier + 0x5703 凭据）
- [x] **letter builder 精修（2026-12-04 完成）**——rgi::letter_caps
      （IdentifyCaps + enforce_letter：recvmsgs 消息过滤/UTF-8 字符级
      截断/窗口裁剪），tunnel 发送统一过 enforce；语义修正：0x5201
      的 maneuver_current_list 是车端槽位窗口指针（与信内 burst 独立）
- [ ] 真机清单：specifier 静默性/FGS 前台资格/Suggestion 通道
- [x] **mock 车容量断言（2026-12-04 完成）**——车侧 `check_capacity`
      （自声明不可违反：字符串字节/车道窗口）+ 发送侧 enforce 字节级
      统一；宽容度拨杆收窄为"严格档增量"待办（宽松档即现状校验形态）
- [ ] 升级路径决策已定（2026-12-04）：**等 catplay 上游修锁语义**——
      锁只影响 labcar（catplay rx = 实验室车侧），真车路径不受影响
      （真车 rx 是车机固件）；翻 vendor 开关破坏零改动原则不值；
      现状已由 `enforce_pairing_upgrade_hits_rx_session_lock` 固化
      （上游修复后翻绿即验证）

## 7. 文档索引

| 文档 | 内容 |
|---|---|
| docs/rgi-protocol.md | RGI 协议契约：消息、TLV、状态机、时序、车端容忍边界 |
| docs/wireless-protocol.md | 无线手机角色协议：经典蓝牙 RFCOMM 发现/配对、0x5702/0x5703 WiFi 交接、AirPlay 隧道、W1-W4 工程分块 |
| docs/aa-to-rgi-mapping.md | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| docs/mock-car-design.md | mock 车设计：协议栈分层、基座选型、RGI 桩 delta、MFi/无线/TCP 模式 |
| docs/verification.md | 验证计划：测试金字塔（含 L1.5 实车实验）、盒子三形态、CI |
| docs/hardware.md | 硬件要求（盒子视角，Phase 3 参考） |
| docs/box-recon.md | 盒子侦察清单（Phase 3 回归时启用） |
| docs/references.md | 参考仓库与文档、证据日志、置信度与许可证 |
