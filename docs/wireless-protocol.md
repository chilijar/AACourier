# 无线手机角色协议：经典蓝牙 + WiFi + AirPlay RTSP

> **重要修正（2026-12-03）**：本项目早期讨论把无线 CarPlay 的发现/配对信道误记为
> "BLE 配对"。读 catplay 实现后修正：**经典蓝牙（BR/EDR）+ RFCOMM**，非 BLE GATT。
> 对安卓开发反而是好消息：RFCOMM socket（`BluetoothDevice.createRfcommSocketToServiceRecord`）
> 是标准应用层 API。来源：catplay `bluetooth/catplay_bt/src/iap2.rs`（与真 iPhone 互操作的
> 配件侧实现）。

## 1. 全链路分层

```
① 发现     车机在经典蓝牙 EIR 中广播 CarPlay 配件 UUID，CoD 标记配件类
② 连接     手机（我们）扫到 → 连接 → SDP 查询 → RFCOMM channel 19
③ iAP2     同一套链路协议骑在 RFCOMM 流上（与 USB/TCP 同构，RxPump 直接适用）
④ 识别     Identify 握手（车机声明无线能力：sendmsgs 含 0x5703）
⑤ 凭据     手机发 0x5702（空体）→ 车机回 0x5703（SSID/密码/安全/信道）
⑥ 入网     手机加入车机 WiFi（凭据来自 ⑤）
⑦ 会话     AirPlay RTSP over WiFi：初始 SETUP → /info → 配对段
           （category-3 车机强制 /pair-setup+pair-verify → ChaCha；见 §6）
⑧ RGI      iAP2 控制会话隧道于 AirPlay RTSP 连接内 —— 信件走这里
```

## 2. 各层关键常量（catplay 事实）

| 项 | 值 |
|---|---|
| CarPlay 配件 EIR UUID | `ec884348-cd41-40a2-9727-575d50bf1fd3` |
| CarPlay 手机 EIR UUID | `2d8d2466-e14d-451c-88bc-7301abea291a` |
| 配件 CoD（Class of Device） | `0x020040`（mgmt 字节 `[0x20, 0x04]`） |
| iAP2 SDP 服务 UUID（服务端/配件） | `00000000-deca-fade-deca-deafdecacaff` |
| iAP2 SDP 服务 UUID（客户端/手机） | `00000000-deca-fade-deca-deafdecacafe` |
| RFCOMM 信道 | 19 |
| "Wireless iAP v2"（iPhone 侧暴露） | `02030302-1d19-415f-86f2-22a2106a0a77`（未见实际使用） |

## 3. WiFi 凭据交接（0x5702/0x5703）

| 消息 | 方向 | 体 |
|---|---|---|
| 0x5702 RequestAccessoryWiFiConfigurationInformation | 手机→车机 | 空 |
| 0x5703 AccessoryWiFiConfigurationInformation | 车机→手机 | pid 1=SSID(utf8)、2=密码(utf8)、3=安全类型（0=None/1=WEP/2=WPA2/WPA3 过渡）、4=信道(u8) |

车机侧触发条件（catplay `ClientSessionHelper::handle_wifi`）：识别声明含无线能力
（sendmsgs 含 0x5703 且 Identify 带 WirelessCarPlayTransportComponent/param 24），
收到 0x5702 即回 0x5703。

已实现：`iap2::wifi`（解析/构造）+ `CourierSession` 识别后自动请求
（`Event::WifiConfigReceived`）+ testcar 车机侧应答。**实验室级闭环已通**。

## 4. 识别声明中的无线能力

catplay 配件侧 Identify（`CarPlaySessionIdentity`）与无线相关的字段：
- sendmsgs 增 `0x5703`，recvmsgs 增 `0x5702`（仅在 wifi_ssid 已配置时声明）
- param 17 BluetoothTransportComponent（BT MAC，6 字节；值可为任意合法值但**字段存在是承载性的**）
- param 24 WirelessCarPlayTransportComponent（`IAP2-Wireless` + supports iAP2/CarPlay 标志）

**警示（catplay 设备实证）**：param 24 单独出现会被 iPhone 以 0x1D03 拒绝——必须与
param 17 成对出现。真假车机的识别声明需按此核对。

## 5. 剩余工程（按依赖顺序）

| 块 | 内容 | 参照 | 状态 |
|---|---|---|---|
| W1 经典蓝牙传输 | 安卓 `BluetoothAdapter` 扫描（EIR UUID 匹配）→ `createRfcommSocketToServiceRecord` → 流接进现有 CourierSession | catplay `catplay_bt`（Linux/BlueZ 侧）；安卓为平台 API | 待做（轻） |
| W2 WiFi 入网 | `WifiNetworkSpecifier`（用 0x5703 凭据）；弹窗行为已实测（experiments/wifi-probe） | 本项目实验 | 待做（轻） |
| W3 AirPlay 会话 | mDNS/Bonjour 发现车机 → `/info` → SETUP 协商 → 配对加密段 → 流建立 | catplay `catplay_carplay`/`catplay_fairplay`/`catplay_bonjour` | **实验室闭环 ✅（2026-12-03）**：`crates/airplay` 三条路径全绿（明文管道 / 预配对 `/pair-verify` + ChaCha / 强制配对升级实证），双进程 demo 跑通，实测记录见 §6 |
| W4 控制隧道 | iAP2 控制会话在 AirPlay RTSP 连接内的隧道承载（RGI 信件的无线通路） | catplay iap2_session（"AirPlay RTSP transports" 注释） | **实验室闭环 ✅（2026-12-04）**：`crates/airplay/src/tunnel.rs` 全链通（识别→认证→订阅→信件→校验→停订），实测记录见 §7 |

W3/W4 是无线角色的工程主体（catplay 对应 crate 的引入与适配）；W1/W2 相对轻
（平台 API + 已有会话层）。

## 6. AirPlay 会话段实测记录（W3，2026-12-03）

载体：`crates/airplay`（labcar = catplay rx 全真车机模拟 + client = 手机角色），
回环 TCP，测试 `tests/lab_handshake.rs` 三项全绿。

**协议事实修正（读 catplay 源码 + 实验室实证）：**

| 项 | 结论 |
|---|---|
| `/auth-setup`（MFiSAP） | **从未被接收端强制、对拿到可用会话无用**（catplay tx 注释原文）；tx 引导也不调用它（`Connected` 事件里已注释） |
| 真实配对门槛 | `/pair-setup`（HomeKit SRP + Ed25519，CarPlay 魔法 PIN，无需用户输码）：车机分三类——1) 前代无配对、2) 声明 HK_PAIRING_AND_ENCRYPT 但可跳过、3) 强制（未配对 SETUP 必 403） |
| 明文形态 | tx 先尝试 `et=NONE` 明文 SETUP（省 CPU 的降级试探）；rx 默认接受（`ALLOW_PAIR_SETUP_DOWNGRADE=true`，告警"媒体流加密已禁用"） |
| 配对后加密 | `/pair-verify` 产出共享密钥 → 控制信道与 events/timing 通道全部 ChaCha；配对后 SETUP 不再带 `et`，rx 见带 `et` 的请求即协议违规拒绝 |
| W4 挂钩 | rx 的 `AirPlayReceiverSink::open_iap2`（`wireless=true` 硬编码 + CarPlay profile）在每次初始 SETUP 触发——实验室已观测到，返回 `CsmSessionBox` 即通 |

**三条实测路径：**

1. **明文会话管道**（`plain_handshake_completes`）：TCP → 初始 SETUP → `/info` →
   事件（rx 反连端口，tx 主动连）/keep-alive/timing 通道建立；`/info` 应答身份
   端到端往返（labcar 注入 `AACourier`/`labcar-1`，客户端读到）。
2. **预配对快路径**（`pair_verify_session`）：双侧存储预注册对方 uuid+LTPK →
   tx 带 `remote_homekit_id` 直走 `/pair-verify`（跳过 SRP）→ ChaCha 加密会话
   建立。这也是真实无线重连形态（配对身份持久化后每次上车走快路径）。
3. **强制配对升级**（`enforce_pairing_upgrade_hits_rx_session_lock`）：labcar 以
   403 拒绝未配对 SETUP（sink 级模拟 category-3 车机）→ tx 自动走 SRP
   `/pair-setup`（**双侧存储真实落库**，升级机制工作）→ 第二次 SETUP 被 catplay
   rx 会话锁拒绝（**453 Not Enough Bandwidth**）。锁语义：rx 在 initial-setup
   失败后不释放 `shared.lock`（持续到 receiver drop）；真实 category-3 车机在锁
   之前拒绝（`ALLOW_PAIR_SETUP_DOWNGRADE` 开关位置），无此问题。解锁候选：
   vendor 一行开关 vs 等上游修锁；已固化为回归测试，解锁即翻绿。

**catplay 潜在 bug（绕开，未改 vendor）：** `AirPlayTransmitterProxy::shutdown()`
里 `handle.abort(); handle.await.unwrap()` 会因 `JoinError::Cancelled` 恐慌——
demo/测试用 drop 收尾（维护任务随 `AbortOnDropHandle` 中止，连接正常关闭）。

## 7. iAP2 控制隧道实测记录（W4，2026-12-04）

载体：`crates/airplay/src/tunnel.rs`（`run_tunnel` 泵 + 手机侧 `PhoneCsmSession`
+ 车机侧 `CarCsmSession`），测试 `tests/tunnel_handshake.rs` 全绿、双进程 demo
（`labcar-demo` + `courier-air-demo`）跑通。

**架构（catplay 引擎 + 我们的会话逻辑）：**

```text
手机侧（airplay::tunnel）                        车机侧（labcar / 真车）
  AirPlayTransmitterProxy.pop_command()            AirPlayReceiver（catplay 内建）
    ↕ Command::IApSendMessage（RTSP /command）       ↕ 同一命令通道
  AsyncClient(server=true) ←—— iAP2 链路 ——→ AsyncClient(server=false)
    │ catplay link 引擎（手机=链路服务端，              │ catplay link 引擎（车机发起
    │   车机发起 DETECT/SYN，对齐无线真机形态）          │   DETECT/SYN）
    ▼                                                 ▼
  PhoneCsmSession（我方逻辑）                CarCsmSession（我方逻辑）
  0x1D00 发起 → 收 0x1D01 → 0x1D02          收 0x1D00 → 0x1D01（含 RGI 组件
  → 0xAA00 → 挑战 → 0xAA05                    与容量声明）→ 认证宽放 → 0x5200
  → 收 0x5200 → 发信件                        订阅 → 收信件逐项校验 → 0x5203
```

全链时序（实验室实测）：DETECT 交换 → SYN/SYN-ACK → 链路 Writable →
识别（210B 声明含 RGI 组件）→ 认证（1024B mock 证书 + 512B mock 签名，宽放）
→ 0x5200 订阅（30B）→ 信件（94B 机动 / 64B 车道 / 156B 路线）→ 车侧 26 项
TLV 语义校验全过 → 0x5203 停订。0.03s 完成。

**三项实测发现：**

| # | 发现 | 处置 |
|---|---|---|
| 1 | **catplay CSM 注册表内建整个 RGI 族的类型**（0x5200 StartRouteGuidanceUpdates ~ 0x5204 LaneGuidanceInformation，含 RouteGuidanceDisplayComponent 组件与容量字段）——进站方向解码为 typed 包而非 unknown 透传；出站方向 `CsmUnknownPacket`（原始 TLV）同样可编码上线（"proxy mode"） | 两侧会话统一走 `rgi_packet()` 归一化：typed 或 unknown → `(msg_id, TLV 载荷)`，语义层（我方 rgi/iap2 crate）只看 TLV。信件出站保持我方编码（BMW 对齐字节） |
| 2 | **catplay mpsc 是"缓存槽"语义**：`take()` 只返回 `sleep()` 期间预取的缓存项——泵若不把 `drain.sleep()` 放进 select，出站帧永远拿不到（车侧能工作是因为 receiver 的事件循环自带 drain 的 sleep） | 泵三路 select：`pop_command`（进站）+ `AsyncClient.sleep`（引擎事件）+ `drain.sleep`（出站预取）。此为首版隧道卡死 30s 的根因 |
| 3 | **iAP2 TLV 字符串为 NUL 终止**（三源实证：catplay `CsmString` 编码补 NUL、carplayd 真机观测解码器容忍去 NUL、Apple 规格 null-terminated）——我方 rgi 编码器此前裸写字符串无 NUL，属真实线格式 bug（对严格解析的真实车机有风险），W4 的 typed 重序列化路径把它暴露出来 | 已修：`rgi::tlv::push_utf8` 补 NUL；新增 `rgi::tlv::utf8_lossy` 容错解码（carplayd 同款容忍度）；identify/wifi/testcar/tunnel 全链解析器同步换用 |

**工程备注：** `iap2::msg::parse_start_body` 转为公开（CSM 隧道与链路成帧两种
承载共用的 0x5200 体级解析）。

**Phase 1b 假导航回放（2026-12-04）：** `crates/rgi/src/script.rs`（`fake_route`：
距离倒数 + 两次转弯 + 到达，13 步 17 消息，间隔参数化）+ `tunnel::run_script`
（泵驱动：订阅触发起播 → 按步间隔到点续发 → `handle.send` 走链路流控通路）+
车侧 `CarTunnelMode::Sequence`（逐消息结构校验 + 序列级状态机校验：首信
RouteSet/末信 Arrived、距离段内非递增、机动列表 [0]→[1] 推进恰一次、机动状态
段内单调、线序 0x5204 先于激活它的 0x5201、burst/车道窗口形态计数；见
Arrived 即停订）。demo：`labcar-demo seq` + `courier-air-demo <addr> replay`
（400ms 可视节奏）。附带修复：labcar-demo 完成条件从"info_served"改为
"隧道停订"（长回放被提前关停 → 手机侧 RetransmissionsExceeded 的 bug——
1a 单封信恰好在 300ms 窗口内完成所以未暴露）。

## 8. AA 宿主协议实测记录（1c，aahost 对真机 AA 17.8）

### 8.1 帧类型语义（aasdk MessageOutStream 权威 + 实测，2026-12-04）

帧 flags = `EncryptionType(8) | MessageType | FrameType`，其中 MessageType 分
**CONTROL(4)/SPECIFIC(0)** 两类、小消息 FrameType 恒为 BULK(3=FIRST|LAST)：

| flags | 消息类 | 实例 | 路由 |
|---|---|---|---|
| 0x0f | ENCRYPTED+CONTROL+BULK | **仅 ChannelOpenResponse** | 通道控制处理器 |
| 0x0b | ENCRYPTED+SPECIFIC+BULK | **其余一切服务消息**（SDR/Ping/AudioFocus/SensorResponse/MediaConfig/KeyBindingResponse/VideoFocusNotification/数据帧） | 服务层 |
| 0x08/0x0c | 缺 BULK 位 = FrameType MIDDLE | —— | 接收端攒帧等 LAST，消息永不完整 |

**实测教训（超时根因链）**：服务应答带 CONTROL 位（0x0c）→ Android 把消息
路由到通道控制处理器 → 消息 ID（0x8002 SensorResponse 等）无注册 → 静默丢弃
→ 手机 `sendSensorRequest timed-out`（2s）→ 视频管线不启动。ChannelOpenResponse
带不带 BULK 手机都容忍（宽松），但服务消息严格执行帧类型路由。aasdk 出处：
`VideoMediaSinkService.cpp:54`（open response=CONTROL）vs `:67/81/95`（config/
ack/focus=SPECIFIC）；`ControlServiceChannel.cpp`（ch0 全 SPECIFIC）。

### 8.2 消息族与消息体（aasdk protobuf 权威）

**Media（ch2 视频/ch4 媒体音频/ch5 导航语音，MediaMessageId）**：
- 0x8000 SETUP（手机→HU）：`Setup{type: MediaCodecType}`——ch2=3(H264_BP)、
  ch4/5=1(AUDIO_PCM)
- 0x8003 CONFIG（HU→手机）：`Config{status, max_unacked, configuration_indices}`
  ——status: 1=WAIT/2=READY；DHU 实测 `08 02 10 02 18 00` =
  READY + max_unacked=2 + 选配置索引 [0]（SDR 声明的第 0 号）
- 0x8001 START（手机→HU）：`Start{session_id, configuration_index}`
- 0x8007 VIDEO_FOCUS_REQUEST（手机→HU）：`VideoFocusRequestNotification{disp_channel_id(deprecated), mode, reason}`——实测 `1001 1800` = mode 1(PROJECTED)+reason 0
- 0x8008 VIDEO_FOCUS_NOTIFICATION（HU→手机）：`VideoFocusNotification{focus, unsolicited}`——应答 `08 01 10 00` = focus 1(PROJECTED 授予) + false

**Sensor（ch1，SensorMessageId）**：
- 0x8001 REQUEST（手机→HU）：`SensorRequest{type: SensorType, min_update_period}`——实测 type=13(DRIVING_STATUS)/10(NIGHT_MODE)，period=0
- 0x8002 RESPONSE（HU→手机）：`SensorResponse{status: MessageStatus}`——`08 00`=SUCCESS
- 0x8003 BATCH（HU→手机）：`SensorBatch`（周期数据）

**Input（ch3，InputMessageId）**：
- 0x8002 KEY_BINDING_REQUEST（手机→HU）：`KeyBindingRequest{keycodes packed}`——实测 50B 键码表
- 0x8003 KEY_BINDING_RESPONSE（HU→手机）：`KeyBindingResponse{status}`——`08 00`

**视频启动完整序列（实测）**：通道开 → SETUP(手机) → CONFIG(HU) →
SENSOR_REQUEST/RESPONSE ×2 → KEY_BINDING_REQUEST/RESPONSE →
**VIDEO_FOCUS_REQUEST(手机) → VIDEO_FOCUS_NOTIFICATION(HU)** → START(手机) →
H264 数据帧。三条应答缺一或帧类型错，管线停在 SETUP 后不再前进。

### 8.3 MessageStatus（shared，status 字段值域）

`STATUS_SUCCESS=0`，`STATUS_UNSOLICITED_MESSAGE=1`，负值为各错误码
（-8 MEDIA_CONFIG_MISMATCH、-18 KEYCODE_NOT_BOUND 等）。

### 8.4 传感器数据流与 launcher 渲染（实测，2026-12-04）

手机对 ch1 的 SENSOR_REQUEST 应答后，**HU 必须持续发 SENSOR_BATCH（0x8003）**：

- SensorBatch：field10 `night_mode_data{night_mode}`、field13
  `driving_status_data{status}`（DRIVE_STATUS_UNRESTRICTED=0）
- 实证：仅回 SensorResponse 不发数据 → 手机 `CAR.WM: Updating video
  configuration. isNightMode: false` 不出现、**视频流停在黑屏 + 中央 AA
  logo 的保守加载态**（launcher 不渲染 app 列表）；补发一拍后 isNightMode
  即被消费
- 周期：REQUEST 应答后立即一拍 + 10s 周期维持（停车/昼夜是手机持续消费的
  状态，停发会回落保守态）

**视觉判读通路**：aahost `AADUMP=<file>` 把 ch2 视频流按 Annex-B 落盘
（CODEC_CONFIG 原样、DATA 跳过 4B 帧头）→ ffmpeg 解帧 → vision subagent
识图。模拟器上 AA VirtualDisplay 为 `Display Id=9`（800x480，FLAG_PRIVATE
不可 screencap，root 也不行——视频流解码是唯一视觉通路）。

### 8.5 CarApp 会话激活链（授权 + 主动焦点，2026-12-04 实测收官）

**ch6 NavigationStatus（Trip）数据流全通的决定性链路**：

1. **首次连接授权**：AA 17.8 首连新"车机"在手机上弹
   `PreflightPhoneWelcomeActivity`（TOS + 权限授权，Continue 按钮）——**不点
   同意 projection 不进 lifetime**，launcher 恒卡 loading、DefaultAppManager
   枚举恒 "not within lifetime"（DHU 同样卡，role holder 无关）。授权后
   `TemplateNavigationService lifetime-aware: true`、`onProjectionStart`。
   授权态持久（force-stop 不丢，重装才丢）。
2. **主动视频焦点宣告**：ch2 SETUP→CONFIG 应答后**宿主立即主动发**
   `VideoFocusNotification{focus=PROJECTED, unsolicited=true}`（DHU gdb dump
   tx-15 形态 `8008 0801 1001`）——授权后的正式流程手机**不发** REQUEST
   等宿主宣告（焦点是宿主权威）；无授权的降级流程手机才发 REQUEST。
   缺主动宣告 → 无 START → 无视频流。
3. **app 启动不走 launcher**（侧载枚举被 validator 恒拒）：手机 intent
   `ShareReceiveActivity`「设为目的地」→ 车机连接态自动走 CarRouteStarter
   （车机端先算路再 start）→ 预导航选路屏 push 到车机 → 宿主 input 点击
   选路行（`send_tap`，ch3 InputReport；AA 17.8 的 AA VirtualDisplay 为
   FLAG_PRIVATE，`input -d <display> tap` 打不中、display id 每会话漂移，
   协议注入是唯一稳定通路）→ `commitPreNav` → `startNavi` →
   `NavigationManager.navigationStarted()` → **TripPusher.updateTrip 生效**。
4. **ch6 消息族实测语义**（NavigationStatusMessageId，deprecated 项仍活跃）：
   - `0x8003 NAVIGATION_STATUS{status}`：1=ACTIVE、3=REROUTING（GPS 跳变）
   - `0x8006 NAVIGATION_STATE{steps{maneuver{type}, road{name}, cue{alternate_text}}}`：
     maneuver type 8=TURN_NORMAL_RIGHT、11=U_TURN_LEFT（完整枚举见
     NavigationManeuver.proto）
   - `0x8007 NAVIGATION_CURRENT_POSITION{step_distance{distance{meters,
     display_value}, time_to_step_seconds}}`：125m→1300m 随推进演化
   - 实测样例：`NAV 状态: ACTIVE / step[0] 机动=type:11 道路="新业路"
     提示="掉头" / 位置: 剩余 1300m ("1.3") ETA 339s`

**验证脚本链**（全自动）：head unit server 开启（UI 解锁）→ aahost 会话
（AADUMP 视频落盘 + AATAPFILE 实时点击文件）→ 手机分享 intent → 车机
选路行点击（视频流 ffmpeg 解码 + vision 识图定坐标，或 CarUiGeometry 数学
推定：routePanel(8,84)+header 44+row 52dp，行 0 中心 ≈(128,154)）→
GPS 推进 → ch6 结构化 NAV 日志。

### 8.6 1c 全链闭环（真数据上"车"，2026-12-04 收官）

**courier-live-demo**（`crates/airplay/src/bin/courier_live_demo.rs`）：单进程
三角色——labcar（车侧，Live 校验模式）+ aahost（AA 宿主，同步线程）+
courier（AirPlay 手机角色）。全链：

```
amapilot 导航（GPS 真实路线：新业路掉头/飞虹路右转/1300m→370m/ETA）
→ AA Trip（ch6 NavigationStatus 族）
→ aahost 解码 → AaTripToRgi 映射（信件经 std→tokio mpsc 桥）
→ AirPlay 会话 + iAP2 控制隧道（tunnel::run_live 泵）
→ labcar 车侧 Live 校验（逐消息结构校验）
```

- **run_live 泵**：信件来源 = mpsc 通道（aahost 线程 blocking_send 投喂），
  订阅前信件在通道缓存、订阅生效后逐封投出（select 的 recv 分支带
  `if subscribed` 条件）；通道关闭后停止等信件防忙转
- **CarTunnelMode::Live**：逐消息结构校验（同 Sequence 单条逻辑，无序列级
  断言——真数据距离可因重算跳升）、见 0x5201 state=NoRouteSet 才停订
  （真实车机语义）、超时由 demo 收尾
- **AATAPFILE 收进 session.run**（实时点击轮询成为 session 的环境变量能力）
- **componentId 对齐**：信件 component_id=0（对齐 1a/1b 形态与车侧校验器；
  0x001E 是 Identify 组件 ID 的候选值，真车实证再定）
- 实测结果：**收信 8 封全过校验**（`[0x5202, 0x5201×2, 0x5202, 0x5201×4]`，
  机动推进右转→掉头、距离倒数 1300→370m、索引递增）

### 8.7 SDR 换我方构造（AASDR=ours，2026-12-04）

- **proto 全量编译**：`crates/aahost/proto/` 的 Service.proto 原为手工裁剪
  版（字段 5-14 缺失），换 aasdk-ref 完整版 + build.rs subset 补
  media.source/bluetooth/phonestatus/vendorextension/radio/mediaplayback/
  mediabrowser/genericnotification/wifiprojection——prost-build 对未列出
  import 的字段会**直接剔除**（生成代码无该字段），完整 import 闭包是
  字段不丢的前提
- **build_our_sdr()**：9 服务逐字段对齐 DHU 623B 实抓（sensor 三件套/
  视频 800x480@60 H264 density160/38 键码+触屏/媒体 16k+48k/导航语音 48k
  双声道/navstatus IMAGE 500ms/phone 空声明/vendor 白名单/mic 16k）+
  PingConfiguration{3000,1000,200,5}；**身份换 AACourier/courier-host**
  （非 DHU 伪装；deprecated 身份字段同步填齐——部分 AA 版本仍读旧字段）
- **AASDR 环境变量**：`ours`（构造）| 默认 `dhu`（623B 重放基线，保留
  A/B 对照能力）
- **真机 A/B 验收**：两形态均被 AA 17.8 完全接受——九通道全开 + 视频流
  + ch6 真数据 + courier-live-demo 全链（车侧 8 封信件校验全过）；
  回归测试 `our_sdr_full_form_matches_dhu_service_set` 固化 A/B 契约
  （服务集 1-9 一致、关键配置抽查、身份区分、DHU 资产可解码）

### 8.8 mock 车容量断言 + 长度语义定案（2026-12-04）

- **长度语义按字节**（协议 TLV 的 max*Length = 字节长度——与车端断言
  同基准）：`rgi::letter_caps` 截断从字符级改为**字节级 UTF-8 安全边界**
  （`is_char_boundary` 回退，不撕裂多字节）
- **车侧容量一致性断言**（mock-car-design §3.4 的"自声明不可违反"）：
  `check_capacity` 全模式生效——0x5202 描述/后接路名、0x5201 当前路名/
  目的地 ≤ 声明字节；0x5204 车道组 ≤ min(8, 声明窗口)；DECLARED_CAPACITY
  与 identify_declare 同源镜像（24/32/16/6）
- 4 项单测：1b 实测文案 31B≤32B 通过、33B 超长拒、30B 路名拒、7 车道 > 6 拒
- 待办收窄：宽容度拨杆的"严格档"增量断言（真车兜底形态的 strict 档：
  距离 -1 不允许/junctionType 必须 0/线序严格）——宽松档即现状校验形态

### 8.9 L2 真数据回放 + Phase 2 视频转发侦察（2026-12-04）

**L2 回放**（`airplay/tests/live_replay.rs`，零模拟器依赖）：
- 真机 ch6 序列固化 `aahost/fixtures/nav-replay.bin`（10 条：ACTIVE →
  机动窗口 → 位置拍 → REROUTING ×2 → 机动推进 → 距离倒数）
- `aahost::nav_pipeline`：ch6 → 信件的**纯管道**（session 与回放/测试
  共用同一实现——session 重构为委托调用，消双份逻辑）
- 集成测试：fixture → NavPipeline → 信件脚本 → AirPlay 隧道 → labcar
  Live 校验（逐消息结构 + 容量）——CI 可跑的真数据全链回归

**Phase 2 视频转发侦察**（中控屏点亮 AA 生态——AACourier 另一半主张）：
- API 链路已通读：`AirPlayTransmitter::setup_screen(latency)` →
  `ScreenTransmitProxy::push_frame(EncodedVideoFrame{pts, w, h, data,
  config})`——**data 直接是 Annex-B H264**（aahost ch2 DATA 消息的原生
  格态，`[4B 帧头][Annex-B]` 每消息一帧）
- 转发形态：AA 帧 → 剥 4B 头 → EncodedVideoFrame（800x480）→ push_frame；
  加密/打包由 catplay screen_tx 内部处理
- 待解项：pts 对齐（AA 帧号 → media_clock）、VideoConfig 声明时机、
  车机 /info 的 displays 分辨率协商（AA 800x480 vs 车机显示声明）

### 8.10 Phase 2 视频转发：lab 闭环与合并泵（2026-12-04）

**通路**（零转码——AA 的 H264 Annex-B 就是 CarPlay 屏幕流的原生输入）：

```text
aahost ch2 ──CODEC_CONFIG(0x0001)──→ VideoPump.push_avcc_config(sps_pps 原样)
          ──DATA(0x0000)[8B 时戳µs]──→ VideoPump.push_frame(Annex-B, pts=now+latency)
                                       ↓ catplay setup_screen → screen_tx 加密/打包
                                       ↓ RTSP
                                    车机 open_screen → ScreenReceiverSession → 屏幕
```

- **`aahost::video_pipeline`**：ch2 → `VideoEvent`（Config/Frame）纯管道
  （会话 live 投喂与 fixture 回放共用，与 nav_pipeline 同构）。keyframe 判定
  = Annex-B NAL type 5（IDR）扫描。
- **`airplay::video`**：`VideoPump`（转发核心，可嵌入任意泵）+ `run_video`
  （独立泵）。catplay 约束实证：**先 `push_avcc_config` 后帧**（NotConfigured
  拒收）、**首帧须 IDR**（needs_keyframe）、`AvccConfig.sps_pps` 直接吃
  Annex-B 原始字节（catplay 自测试同形态）、`pts` 是绝对 Instant（AA 帧号 →
  media_clock 对齐是 v2 待办）。
- **labcar 屏幕收流**：`open_screen` 从 NotSupported 占位换真实
  `LabScreenSink`（配置/帧统计 + Annex-B 结构校验）——车侧断言有了观测面。
- **合并泵 `run_full`**（真车形态）：iAP2 信件 + 屏幕视频**同一 AirPlay 会话**
  ——`pop_command` 由隧道泵独占，视频事件并入 select（`run_live` 变薄包装，
  行为兼容）。

**终末冲刷窗口（教训，与 §泵死等同族的第三课）**：源尽即 break 会**丢信件**——
burst 期间事件流（信件/视频 recv 恒 ready）挤压 select，车机 ACK 滞留命令
队列、drain 预取不足、**链路流控窗口不推进**（引擎余帧发不出去）；实验实证：
禁用早退 → 信件全到，启用早退 → 信件零到。修法：源尽后进入 300ms 冲刷窗口
（事件分支全禁用，命令/预取/引泵全速跑），期满静默收尾。

**测试三级**：video_pipeline 单测（3）→ `video_replay`（视频单流端到端，
24 帧 fixture）→ `full_replay`（双流同一会话：iAP2 Live 校验 + 屏幕统计
同时命中）。fixture：`aahost/fixtures/video-replay.bin`（2026-12-04 真机
launcher 屏捕获，SPS/PPS + IDR + 23 delta，4.6KB）。

**demo**：courier-live-demo 合并形态（信件+视频双流，`AAVIDEO=0` 关视频）。

**DATA 体格式定谳（两次踩坑后的结论，2026-12-04/05 真机实证）**：
`DATA body`（剥 2B msg_id 后）= **`[8B 呈现时戳 µs BE][Annex-B 一帧]`**。
- 依据一：aa-proxy overlay.rs 的 `frame_data[2..10]`（时戳）/[10..]（AU）是
  **全消息坐标**（含 2B msg_id）——换算到 body 即减 2；
- 依据二：时戳值 `0x00000002b0b5665d` ≈ 11516s 与模拟器 uptime 吻合；
- 坑 1（4B 剥离）：每帧 4B 杂讯进 catplay 屏幕编解码器 → NAL 解析失败 →
  流被关（`Video(Send(Closed))`）；
- 坑 2（10B 剥离，误把 aa-proxy 全消息坐标当 body 坐标）：吃掉起始码前
  2B → keyframe 扫描永远找不到首个 start code → **全帧 needs_keyframe 拒**
  （探针实证 530 帧全 kf=false）。

**live 级验证（模拟器 AA 17.8 真数据，2026-12-05）**：合并形态 25s 跑，
emulator launcher 屏 H264 流 **532/532 帧到达 labcar**（1 IDR、644KB、
Annex-B 结构违规 0、配置 800x480、iAP2 隧道同时 identified+subscribed）。
PTS 对齐：v1 = 到达时刻 + latency；AA 时戳（µs 单调）已在 VideoEvent 里
携带，v2 做 media_clock 锚定。

### 8.11 Phase 2 反向通路：车机输入（触摸 + dpad）经 HID 回传（2026-12-05）

**通路**（CarPlay 的输入承载是 HID，不走触摸专有协议）：

```text
车机（触摸屏/旋钮）                        手机角色（AirPlay）           aahost
  /info.hidDevices[] 自声明格式 ──────→   （v1 不读 descriptor，
  /command hidSendReport {report} ─────→  HidDecoder 按主流形态解）
                                           │ 5B 触摸 / 1B 按键
                                           ▼
                                          InputEvent（Android keycode 域）
                                           └→ std mpsc → aahost set_input_rx
                                                 │ run 泵吸 → ch3 INPUT_REPORT
                                                 ▼
                                               AA App（触摸/焦点）
```

- **报文格式**（真车实证文档 CarPToCarL + Audi `eso_touchScreen`）：
  - 触摸 5B：`[tip<<7 | 保留][X u16 LE][Y u16 LE]`（tip 1=按下/0=抬起）；
  - dpad/按键 1B：`[usage]` 按下、`[0x00]` 抬起（**解码器有状态**——记上一
    用法码）；usage 为 HID 键盘页（0x52 上/0x51 下/0x50 左/0x4F 右/0x28
    确认/0x29 返回/0x4A Home），≥0xB0 按 Consumer 页解释（媒体键）。
- **AA 侧编码**（`aahost::input`）：TouchEvent(3){pointer{x,y,pid}, action}
  / KeyEvent(4){keys[{keycode, down, metastate}]}——与 send_tap 历史形态
  同构（同一 InputReport 信封，字段号对 aasdk proto 对拍）。
- **映射表**：HID usage → Android keycode（19/20/21/22 dpad 四向、66 确认、
  4 返回、3 Home、85/87/88 媒体三键）。
- **Siri 键不走 HID**（`requestSiri` 命令——真车注意）；夜间模式
  `setNightMode`；缩放 `changeMapZoomLevel`。
- **labcar 注入 API**：`input_injector()`（send_touch/send_key——把手在
  init 存档）；demo 的 **AAHIDFILE**：每行 `tap <x> <y>` / `key <name|0xNN>`
  经全链路回程（消费即清空）。
- **实测**（模拟器 AA 17.8，2026-12-05）：tap+key 注入 → `TX ch3 0x8001`
  精确到达（tap=DOWN+UP ×2、key=press+release ×2）；**点按命中 dock 的
  YouTube Music 图标 → 车机画面从"地图+媒体分屏"切为全屏 YouTube Music
  （视频流前后帧对比 + 识图确认）**——AA App 真吃进点按并打开应用。与视频
  流（1183 帧）同会话并存。
- **真车待办**：读 `/info.hidDevices[].hidDescriptor` 动态适配（v1 硬编码
  主流形态）；多点触摸（每触点一报文）；touchpad/相对量（iDrive 旋钮的
  RelativeEvent 通道）。

### 8.12 Phase 2 音频转发 + pts 对齐 v2（2026-12-05）

**音频通路**（零转码——SDR 声明即 PCM，AA App 直接发 PCM）：

```text
aahost ch4/ch5 ──DATA(0x0000)[8B 时戳][PCM i16 LE]──→ AudioEvent
                                                     │
              setup_audio(MainAudio, Media,     PCM_48000_MONO)   ← ch4 媒体
              setup_audio(AltAudio,  Default,  PCM_48000_STEREO) ← ch5 导航
                                                     │ RelayRecorder.init(ring)
                                                     │ ring.write(样本)+control.start
                                                     ▼
              catplay audio_tx（RTP/UDP 实时排空）→ 车机喇叭
```

- **DATA 体格式**：`[8B 呈现时戳 µs BE][PCM 样本]`（aasdk `AudioMediaSink
  Service::handleMediaWithTimestampIndication` 实证——messenger::Timestamp
  前置，与视频同构）。
- **机制**（catplay 实证）：发送侧输入是 `AudioRecorder` trait——RTP 任务
  建 PCM 环（生产者交 recorder），recorder 自主灌数据 + `control.start()`
  开传。本实现把环转交 `AudioPump`（事件到即写环；首事件 start；满环
  Partial 尾部丢弃计溢出）。
- **ch5 = AltAudio**：CarPlay 的导航语音通道（媒体播主音、导航提示插
  AltAudio——车机混音）。媒体/导航延迟 30ms（低延迟语音形态）。
- **labcar**：`open_audio` 返回观测 player（环 stat 增量计样本——零拷贝）。
- **测试**：`audio_replay`（合成正弦 PCM fixture 67KB：媒体 6 事件/14.4k
  样本 + 导航 4 事件/19.2k 样本）——手机侧全入环零溢出，车侧双流开 +
  锚定 + 样本经 RTP 到达。真机音频到达后可直接换 fixture（同容器）。

**pts 对齐 v2**（`VideoPump`）：AA 时戳（µs 单调）**锚定墙钟**（首帧对齐）
+ latency；外推早于当下的帧钳 now（即到即播）。v1 恒 `now+latency` 在
到达突发时会突发显示，v2 保源侧节奏。AA 时戳在 VideoEvent 里携带
（`pts_us`）。

### 8.13 APK 交付（手机直装形态，2026-12-05）

**产物**：`android/build-apk.sh` → `android/app/build/outputs/apk/debug/
app-debug.apk`（aarch64，含 libcourier.so ~19MB）。

- **结构**：`crates/android`（JNI cdylib——桥接 courier-live-demo 真车拓扑：
  aahost 连**本机** 127.0.0.1:5277（手机上的 AA App head unit server）+
  AirPlay 手机角色连车机 → run_full 四流）+ `android/app`（单 Java
  Activity：AA 设置入口按钮 / 车机 IP 输入 / 开始 / 状态轮询）。
- **配对持久化**：`HomekitStorageFile::file`（app files 目录）——首配
  SRP PIN 后走 pair-verify 快路径。
- **构建链**（坑全记 AGENTS.local）：cargo-ndk（`-P 26` 平台语义）/
  openssl vendored 直接可编 / fdk-aac-sys 的 AOSP 私有头经
  `android/shim/log/log.h` 垫片 / libopus 预建（cmake+NDK 工具链，
  `OPUS_LIB_DIR`）/ 3 处 vendor cfg 偏差（登记 AGENTS.md）。
- **App 内 logcat 日志器**（`LogcatLogger`——catplay 内部日志直通，
  tag `AACourier`）；labcar 侧 `LABLOG=1` 同款。
- **冒烟**（模拟器，adb reverse→0.0.0.0 直连混合形态）：APK/so/JNI/
  桥线程/**aahost 连模拟器自身 AA 服务器**/AirPlay 握手+iAP2 DETECT
  全通；**UDP 回程（timing）被模拟器双层 NAT 拒**（ICMP 实证——真车
  WiFi 手机 IP 直连可路由，不适用）。完整协议闭环仍以桌面 189 项测试
  为 CI 判据。
- **Kotlin 终态复位**：状态含 失败/收尾/结束 时自动复位运行旗（可直接
  再点开始——aahost 线程按 run_secs 自然收尾不等清旗）。

### 8.14 真机实战与 AA 18.1 uid 墙（2026-12-05，Samsung S22/Android 16）

**真机链路验证**（SM-S9010，AA 18.1.664444）：
- aahost 对真机 AA 18.1 完整握手 ✓（版本交换/TLS/AUTH——经 adb forward，
  与 17.8 协议同构）
- 真手机 App 全链：桥服务/JNI/AirPlay 会话/屏幕流 SETUP 全通 ✓（经
  adb reverse 至桌面 labcar——屏幕流 RTSP 往返比模拟器走得更远）
- 开机链/BT 触发/watcher 自愈/无障碍一键启动在真机 Android 16 全部实
  测通过

**三坑修复（真机实证）**：
1. **裸 TCP probe 楔死单连接槽**（probe 被当成"车机连上"，槽位永不释放
   ——干净关闭才释放，错 flag 的协议帧同样楔死）→ 全链去 probe 化：AA
   server 状态只信无障碍自动化结果（菜单显示 Stop = 已在跑）
2. **自动化点 Stop 自杀 bug**：服务器在跑时菜单显示 "Stop head unit
   server"，旧逻辑把 Stop 也当点击目标（一点就把服务器关了）→ Stop 只
   检测不点击
3. **中文 IME 全角冒号**：`192.168.0.104：1` 解析失败 → 输入归一化
   （`：`→`:`）

**AA 18.1 uid 墙（本会话最重要发现，同手机形态的死刑判决）**：
| 连接方 | 18.1 的 5277 |
|---|---|
| shell（nc） | ✅ 秒回 VERSION_RESPONSE |
| **app uid（run-as 同款字节）** | ❌ accept 但永不读 |
| adbd/root（forward） | ✅ 全握手 |

结论：**18.1 给 head unit server 加了按 uid 的静默过滤**（只伺候调试
身份）。同手机 App 的 aahost 在 18.1+ 上无法连通本机 AA——出路：
- **盒子形态（Phase 3 升为主路径）**：标准无线 AA 传输（BT 配对→WiFi
  →TCP），不经 5277、无 uid 问题——AA 协议栈/四流转发/全部现有资产
  平移
- 或锁 AA ≤17.8（模拟器实证 app 直连可通；Play 关自动更新——用户
  自选，17.8 APK 已提取存 ~/tmp/aa17）

**顺带实证**：AA server 单连接槽 + probe 楔死行为在 force-stop 重启后
**不重置**（状态毒化跨重启）；WiFi 自动入网/mDNS 在真机网络待验证
（模拟器无真实 WiFi L2）。
