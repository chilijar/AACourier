# AI 开发指南

## 项目上下文

项目代号 **AACourier**（安卓世界往 CarPlay 世界送信的信使；中控屏画面是它送的
第一类货，HUD 箭头是新增的一类）。使命：让 AA→CarPlay 转接盒子获得 CarPlay
的**导航元数据通路**——设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance
（RGI，0x5200–0x5204）消息，使车机 HUD/仪表渲染转向指引；数据源来自 Android 侧
（Android Auto Trip，正道 = 本机 aa-host 直达）。

命名层次：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= **Courier**；RGI 消息
族在注释/文档里的昵称 = **信件（letter）**。

当前阶段：**pi 类 Linux 开发板上的无线桥接**。Zero 3W 已用 S22/S25 验证无线 AA、
双机绑定与不抢占换机。`--car-forward` 在实验室车机验证了双屏、声音、导航信件和输入；
BMW MGU-43 实车已确认 H.264 主屏显示和旋钮操作，收到导航订阅。HEVC 和
主动换机宽限期的验收范围见 `hardware/radxa-zero-3w/README.md`，下一步见 `PLAN.md` 的「pi 板形态续点」。

## 技术栈

- Rust 单一 cargo workspace（edition 2021），整仓 GPL-3.0-or-later
- 三源合成：catplay crates（CarPlay 协议基座，vendor/ 目录）+ carplayd
  `carplay-metadata`（RGI TLV，公有领域，反向适配）+ 自研（aahost/映射层/隧道）
- prost（protobuf 编译，aahost 的 AA 控制消息）
- openssl（aahost TLS 隧道，vendored——pi 交叉编译免系统依赖；aasdk 开发证书）
- 部署形态：**pi 类 Linux 开发板上的原生守护进程**（`crates/aacourier`，
  除 glibc 外无外部运行时依赖——libopus 静态链接，由仓库的
  `.cargo/config.toml` 设 `OPUS_STATIC=1`）。同手机 APK 形态已移除（2026-12-13，见 git 历史）；
  开发验证走模拟器 + adb（见「AA 侧」）

## 项目结构

```
crates/
├── rgi/       # RGI 信件编码：语义模型（types/letter/msg）、TLV 构造
│              #   （NUL 终止字符串）、固定信件、假导航回放脚本（script.rs）
├── iap2/      # 信封：链路层（link.rs：SOP 成帧/校验/seq-ack/SYN，真机抓包
│              #   向量对齐）+ CourierSession 状态机（session.rs：流式收包/
│              #   DETECT 容忍/0x5200-0x5203）+ identify/wifi（0x5702/0x5703）
├── aahost/    # AA 宿主协议件（"车机"角色）：
│              #   wire.rs（AA 信封成帧）、proto.rs（prost 编译的 aasdk
│              #   protobuf 子集）、session.rs（会话：版本→TLS→AUTH→SDR→
│              #   通道开→四路出口；主动保活 + 停滞看门狗；开发者身份）、
│              #   link.rs（**无感建链**：adb 自动拉起/首连授权/回收/重连
│              #   的 supervisor，tcp 直连，listen 等手机连入）、input.rs
│              #   （反向输入 ch3 编码 + CarPlay HID 按键翻译表）、
│              #   video_pipeline / audio_pipeline / nav_pipeline（ch2/ch4+
│              #   ch5/ch6 → 事件的纯管道）、tests/（mock phone：AA 手机侧
│              #   的独立实现，零模拟器回归）、certs/、fixtures/
├── airplay/   # W3/W4 集成层：client（AirPlay 手机角色会话）、labcar（实验室
│              #   车机）、input（HID 报文解码：触摸/dpad → InputEvent）、tunnel（AirPlay 会话内的 iAP2 控制隧道：识别/
│              #   认证/订阅/信件投递 + run_script 假导航回放）
├── testcar/   # 假车机：TCP 车机角色（握手→订阅→信件逐项语义校验→停订）
├── refcar/    # 参照车机：carplayd 对拍，接受我们的完整协议栈
├── aacourier/ # **守护进程**（pi 板部署形态）：组装无感建链 + 会话 + 四路
│              #   接收出口（视频/音频/信件落盘与计数、车机按键注入文件）；
│              #   carlink.rs = CarPlay 连线（定位车机 / 配对记录落盘 +
│              #   /pair-verify 快路径 / iAP2 握手 / 会话保持 / 断线重连 /
│              #   会话上的转发泵）；cluster.rs = 仪表屏声明跟随车机的协调；
│              #   video_policy.rs = 主屏选码（无自动降档、无档位记忆，手动
│              #   限制用 AAC_VIDEO_MODE）；
│              #   forward.rs = AA 侧出口 → 车机会话的桥
│              #   （留存编码配置、车机中途接入时请手机补发关键帧；仪表画面在
│              #   车机有第二块屏时另起一个转发泵送到 CarPlay 的第二路屏幕）
├── courier/   # Courier 客户端：TCP 实验室模式 demo
└── vendor/    # catplay 树（路径依赖，exclude 出测试面）+ carplayd 元数据
```

文档索引见 README.md / PLAN.md §7；总计划与决策记录在 PLAN.md。

## 关键协议事实（结论速查，全部实证）

### AA 侧（aahost ↔ 手机 AA App）

- **5277 连接方向**：AA App 是 TCP 服务端（监听 `*:5277`），车机端是
  客户端。会话层与连接方向无关；开发验证经 `adb forward tcp:5278 tcp:5277`
  连入（`aahost::link` 的 adb 形态自动做）。AA 协议角色不随 TCP 方向变：
  即使盒子作 TCP 服务端等手机连入，仍由车机端发 VERSION_REQUEST。
- **信封**：`[1B channel][1B flags][2B BE length][payload]`（wire.rs，实抓
  字节向量对齐）。
- **非零通道控制帧需要 CONTROL 位（flags=0x0f）**——仅 ENCRYPTED|BULK(0x0b)
  时 Android 不识别为通道控制帧，ChannelOpenResponse 被静默丢弃（九通道
  "开而不通"的根因；aa-proxy-rs 注释交叉验证）。
- **ChannelOpenRequest 到达在目标通道上**（ch1-9，非 ch0）；应答也发在目标
  通道上。
- **SDR 服务 ID 是 aasdk ChannelId 1-9 连续编号**，非现代 GAL 类型号
  （sensor=1, video=2, input=3, media_audio=4, guidance_audio=5, nav=6,
  bt=7, mic=9）。
- **AudioFocusRequest(RELEASE=4) 须回 LOSS(3)**——恒回 GAIN 触发 10k+/30s
  请求风暴。
- **AV 通道消息**（0x8000 族）：SetupRequest(0x8000)、StartIndication(0x8001)、
  StopIndication(0x8002)、Config(0x8003)、ACK(0x8004)。Config 应答 DHU 实测
  形态 `80 03 08 02 10 02 18 00`。
- **AV ACK 字段 2 是本次确认的帧数**（2026-12-18，Zero 3W + S25 AA 18.1）：
  主屏、仪表、导航音频、媒体均每条完整 DATA 回 `Ack{session_id, ack: 1}`，不按
  TLS 分片确认，STOP 清除该通道会话号。累计值会导致手机在媒体或仪表约第 4097 帧
  主动拆链，见 `docs/wireless-protocol.md` §8.22。
- **ch2 视频 DATA 体**（剥 2B msg_id 后）= `[8B 呈现时戳 µs BE][Annex-B 一帧]`
  （aa-proxy overlay.rs 全消息坐标 [2..10]/[10..] 减 2；时戳=模拟器 uptime
  实证）——剥 4B 会让杂讯杀 catplay 屏幕流，剥 10B 会让 keyframe 判定恒
  false（起始码被吃）。CODEC_CONFIG(0x0001) 体 = 纯 Annex-B SPS/PPS。
- aahost 的 SDR 默认为**我方构造**（身份 AACourier，九服务形态与 DHU 623B
  实抓逐字段对齐）；`AASDR=dhu` 切回重放 `fixtures/dhu-sdr.bin`（A/B 基线）。
- **开发版 head unit server 的三个前提**（2026-12-13 实测，`aahost::link`
  的 adb 形态全部自动处理）：① 组件 `exported=false`——直启它的 `am start-
  foreground-service` 只有 **root 的 adbd** 能成功（userdebug 模拟器先
  `adb root`；shell 身份报 `Requires permission not exported`）；
  ② 模拟器**冷启动后**须重设角色
  `cmd role add-role-holder android.app.role.SYSTEM_AUTOMOTIVE_PROJECTION
  com.google.android.projection.gearhead`（amapilot `scripts/dhu-connect.sh`
  的第 1 步；本仓的 supervisor 不做这一步）；③ 新"车机身份"首连时手机弹
  授权页 `PreflightPhoneWelcomeActivity`，点 Continue 后须重开投影——
  supervisor 检测到该页会自动点掉并回收重开。
- **保活 ping 由车机发起**（2026-12-13 真机采样）：手机**不主动 ping** 车机
  ——静屏 20s 内零 ping 帧、零视频帧（静止画面不编码）。车机每秒发明文
  ch0 的 PING_REQUEST（aasdk `sendPingRequest` 同形态），手机回明文
  PING_RESPONSE 回显时间戳。所以存活判定只能看"己方 ping 有无应答"；
  "一段时间没有入站帧"在静屏时必然误判。
- 手机服务器失败会话后**楔死**——重连前必须 force-stop AA App 重开 head
  unit server。TCP 层断开（正常关闭 / kill -9）不算失败会话，可直接重连
  （2026-12-13 实测）；`aahost::link` 只在握手失败或协议级结束时回收。
- **车机身份与侧载应用**：手机把 SDR 的 `make/model` 认作官方开发用机
  （`Google` / `Desktop Head Unit`）时才允许**非 Play 安装**的应用出现在
  车机桌面（`CAR.VALIDATOR` 否则恒 `Package DENIED`）。`AaHostSession::
  set_developer_identity(true)` 只换这四个身份字段；守护进程在 adb 形态
  默认开启，tcp/listen 形态默认关闭。换身份 = 新车机，会再弹一次首连授权。
- **音频通道语义**：AA `AudioStreamType` 为 `GUIDANCE=1 / SYSTEM_AUDIO=2 /
  MEDIA=3 / TELEPHONY=4`。SDR 服务 4（ch4）是**导航播报**（单声道 16k/48k），
  服务 5（ch5）才是**媒体音乐**（48k 双声道）——与 DHU 623B 实抓一致。
  2026-12-13 之前的代码把两者标反，已更正（`audio_pipeline` 模块文档）。
- **仪表显示屏（2026-12-13 模拟器实测）**：服务发现里追加一项
  `display_type = CLUSTER`、`display_id = 1` 的视频 sink（800x480@30）和一项
  `display_id = 1` 的输入源（方向键 + 副触屏），手机连上后即打开这两个通道。
  **Setup 后必须主动给这块屏发 VideoFocusNotification（PROJECTED），手机才
  开始出画面**——不发是 0 帧，发了之后 App 的仪表会话一启动就有画面
  （导航开始前即有）。画面形态与主屏相同（Annex-B，DATA 头 8B 时戳）。
- **编码配置与关键帧只在画面流开始时发一次**（2026-12-13 模拟器实测，AA 17.8）：
  三场 110–200s 的会话里，主屏的编码配置各 1 次、关键帧各 1 个，仪表屏的
  关键帧 1–2 个。车机晚于手机接入时等不到它们，转发泵也就一直没有画面可送。
  补救办法（与 aa-proxy-rs 相同）：在该通道上连发两条**主动**的
  `VideoFocusNotification`，先 NATIVE（focus=2）再 PROJECTED（focus=1），手机
  随即 `StopIndication` → `StartIndication` → 重新发编码配置 → 关键帧，会话
  不断。注意 `VideoFocusMode` 是 PROJECTED=1 / NATIVE=2（NATIVE 不是 0）。
  会话层入口是 `AaHostSession::set_control_rx` + `SessionControl::VideoKeyframe`。
- **转发桥与建链顺序无关**：手机与车机谁先连上不受控制，任何一侧重连都会
  再出现另一种顺序。所以桥（`aacourier::forward::ForwardHub`）留存主屏最近
  一次的编码配置，新的车机会话建立时先补发给转发泵；转发泵拿到配置后仍在等
  关键帧时，经 `ForwardHub::request_video_keyframe` 请手机补发（间隔 2s、至多
  3 次；车机发来 `forceKeyFrame` 时同样转给手机，按它指明的显示决定请手机在
  哪一路补发）。
- **仪表显示屏的声明跟随车机**（2026-12-13，模拟器 + 实验室车机）：向手机声明
  仪表屏只能在建链时做，而车机有没有仪表屏、多大，要等车机会话建立后从它的
  `/info` 里才知道。守护进程（`aacourier::cluster::ClusterPlan`）记下最近一台车机
  的仪表屏和手机当前会话的声明：不一致时经 `SessionControl::Reconfigure` 请手机
  会话重建一次，车机连线等新会话建好再转发（实测重建 2.6s）。需要重建的时刻只在
  车机会话刚建立时，车机屏幕上还没有画面。重建后服务集变了也不会再弹首连授权。
  `--cluster-display` 是手动指定：没有车机信息时也声明。
- **仪表屏的分辨率是固定几档**：AA 的服务发现只能在 800x480、1280x720、1920x1080、
  2560x1440、3840x2160 里选（`VideoCodecResolutionType`，见
  `aahost::session::ClusterResolution`）。给车机的仪表屏挑面积不小于它约三分之二
  的最小一档。模拟器实测，手机按声明的档位出图（声明 1280x720，收到的仪表画面
  就是 1280x720）。
- **仪表画面送到 CarPlay 的第二路屏幕**（2026-12-13，模拟器 + 实验室车机）：
  手机一侧，仪表画面与主屏用同一套办法（留存编码配置、请手机补发关键帧，
  `SessionControl::VideoKeyframe` 的通道换成仪表屏所在的 10）。车机一侧，只有
  `/info` 里有 uuid 不同于主屏的显示、且启用了 `altScreen` 时才建立 stream 111
  （会话建立时我方请求 `altScreen`，车机不支持就不会启用，不影响会话）。
  实验室车机用 `LABCAR_ALT=1`（或 `LABCAR_ALT=1440x540`）声明一块仪表屏。
- **资源占用（2026-12-13，x86 电脑上实测）**：只接收时占单核 0.2%（画面静止）到
  1.0%（导航 + 音乐），常驻内存约 10 MB；转发主屏导航 + 音乐时 2.7%，约 15 MB。
  实测时视频约 170 KB/s、音乐 48k 双声道。估算到 Zero 3W（Cortex-A55，按单核约为
  测量用电脑的六到八分之一计）：转发时约占一个核的两成，视频码率达到 20 Mbit/s
  时约占一个核。在真实的 A55 板子上和高码率画面下没有测过。测量时发现并修复了
  转发泵的一次空转（见 docs/wireless-protocol.md §8.20）。
- **导航信件是增量的，车机中途接入要先补一封完整的**（2026-12-13，模拟器 +
  实验室车机）：`0x5202` 只在机动列表变化时发，`0x5201` 里的 RouteSet 只在导航
  开始时发一次。车机会话开始转发时，经 `SessionControl::ResendNavigation` 让手机
  会话按当前快照重发一封完整的（RouteSet + 全部机动，机动换用新的索引）；车机
  订阅之前到达的信件留在通道里，订阅生效后按序送出。
- **导航数据里没有车道**（2026-12-13 模拟器实测，AA 17.8）：amapilot 的行程
  带车道（其日志 `lanes=2 +img`），但手机发来的 NavigationState 每步只有
  `maneuver.type`、`road.name`、`cue.alternate_text`（约 47 字节），没有
  `lanes`；原因未定位。每条消息只含当前一步。CurrentPosition 的距离带
  `display_value` / `display_units`。车道 → 0x5204 的解码与映射已就绪
  （`nav_pipeline::lane_angle`、`rgi::AaTripToRgi`），线上有车道即生效。
- **车机按键 → 手机**：全部经 ch3 `KeyEvent{keycode, down}`，键码 = AA
  `KeyCode` 枚举（与 Android keycode 同值）。翻译表 `aahost::input::HID_KEYS`
  + SDR 的 `keycodes_supported` 自动包含全部可译键码。真机实测有效的有：
  车机"媒体"/"导航"硬按钮 65537/65538（切换车机当前应用）、媒体键 85/126/
  127/87/88、音量 24/25、搜索 84（打开 AA 语音搜索浮层）。语音键译成 84
  （`KEYCODE_VOICE_ASSIST` 231 实测无反应）。
- **AA 18.1+ 本地连接 uid 过滤（2026-12-05 真机实证，硬墙）**：head unit
  server 只伺候 shell/root uid 的本地连接——app uid 的连接被 accept 但
  永不读（字节躺 Recv-Q）。实证矩阵：shell nc ✅ / app(run-as) ❌ /
  adbd 转发 ✅ / 模拟器 17.8 app 直连 ✅（17.8 无此检查）。**含义**：
  同手机 App 形态在 18.1+ 被封死（aahost 连不上本机 AA）；出路 = 盒子
  形态（Phase 3——标准无线 AA 传输，不经 5277）或锁 AA 17.8（Play 关
  自动更新）。另：probe（裸 TCP 或错 flag 的协议帧）会占死单连接槽，
  全部探测须为真实会话形态。

### iAP2/RGI 侧

- **iAP2 TLV 字符串为 NUL 终止**（catplay 编码补 NUL、carplayd 解码容忍去
  NUL、Apple 规格明示）——编码器必须 `push_utf8` 补 NUL。
- **catplay mpsc 是"缓存槽"语义**：`take()` 只吐 `sleep()` 预取项——泵必须
  select 上 `drain.sleep()`，否则卡死（W4 首版根因）。
- **RGI 线序**：0x5204（EventComplete）先于 0x5201（guidance）；首信
  RouteSet、末信 Arrived（状态机校验见 tunnel.rs 的 Sequence 模式）。
- catplay CSM 注册表内建整个 RGI 族的类型（进站 typed/出站 unknown 双形态）。
- 现代车机（v280+）的真实门槛是 `/pair-setup`，`/auth-setup`（MFiSAP）从未
  被强制。
- catplay `Proxy::shutdown` 的 abort→unwrap 恐慌 bug：demo/测试用 drop 收尾
  绕开（零 vendor 改动原则）。
- **车机在 AirPlay 会话建立后立刻发起 iAP2 链路握手并等待识别与认证**
  （2026-12-13 实验室车机实测）：不应答它就每秒重发数十帧 SYN
  （`ff 55 02 00 ee 10`）。所以"连上车机"必须包含 iAP2 握手——
  `airplay::tunnel::run_idle`（只握手、不投递）。
- **对端消失时 catplay tx 的命令队列不报"关闭"**：`pop_command()` 一直挂起
  而不是返回 `None`（2026-12-13 实测），可靠的结束信号只有会话关闭事件
  `AirPlayTransmitter::closed()`——长驻的隧道泵必须同时监听它。

### 调试方法论

- gdb 断 `encryptionPipelineEnqueue` 抓 DHU 明文（rsi=data 指针，rdx=长度）；
  条件断点按长度过滤（如 `$rdx > 150 && $rdx < 700` 抓 SDR）。
- amapilot 导航 UI 自动化：搜索英文（"Aoti"）→ 选结果 → "开始导航" ×2；
  GPS 注入 `adb emu geo fix <lng> <lat>`（300m/10s 跳变滤波，勿瞬移）。

## 开发规范

- Rust 标准编码规范；公共项写 `///` 文档注释。
- **零 vendor 改动原则**：`vendor/catplay`、`vendor/carplayd-*` 保持原样
  （发现上游 bug 用调用侧绕开并记录，不修改）。
- 提交：Conventional Commits（`type(scope): description`）。git 身份统一
  `chilijar <chilijar@users.noreply.github.com>`。
- 测试纪律：全仓 `cargo test --workspace` 须全绿后才提交；协议行为变更须带
  实抓字节向量或序列级状态机校验。

## 常用命令

```bash
cargo build --workspace           # 构建（须 PROTOC，见 AGENTS.local.md）
hardware/cross-aarch64.sh          # 交叉编译 aarch64 板上的守护进程；加 --test 连测试一起跑
hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh   # DiPlay / BMW 共享模式，在临时源码副本应用兼容补丁
hardware/radxa-zero-3w/scripts/build-diplay-aarch64.sh --test-link  # 回归 AirPlay iAP2 全零计时参数
cargo test --workspace            # 全仓测试（零模拟器依赖）
/usr/bin/python3 -B -m unittest discover -s hardware/radxa-zero-3w/deploy  # 无线引导、可发现性、配对与换机
cargo run --bin aacourier         # 守护进程：连模拟器（自动拉起 server / 重连）
#   --link adb[/<serial>] | tcp/<ip:port> | listen/[<ip>]:<port>
#   --car <ip:port|auto> [--car-iface <iface>] [--car-pairing <file>]
#     CarPlay 连线：以手机角色连车机，建立 AirPlay 会话并完成 iAP2 握手
#     （auto = mDNS 发现；只连接，不发送媒体和信件）
#   --car-forward       在车机会话上转发主屏画面、声音、导航信件，车机按键
#                       回传手机（须与 --car 同用；车机有仪表显示屏时仪表画面
#                       也转发，手机会话按需重建一次）
#   --cluster-display [--cluster-dump c.h264]
#     手动向手机声明仪表显示屏（默认跟随车机）；仪表画面可单独落盘
#   调试：AACH6DUMP=<file> 把手机发来的导航原始消息按回放格式落盘
#         AAC_TUNNEL_TRACE=1 每 2 秒打印车机会话循环各分支的唤醒次数（查空转用）
#   --video-dump v.h264 --audio-dump a --letters-dump l.log --input-file tap
#   向 --input-file 写指令即可模拟车机输入：`key media` / `key nav` /
#   `key next` / `key play-pause` / `key voice` / `tap x,y` …；
#   `keyframe [main|cluster]` = 请手机补发关键帧（调试用）
cargo run --bin aahost-demo 127.0.0.1:5278        # AA 宿主调试（逐消息日志）
cargo run --bin testcar           # iAP2 层闭环（假车机）
cargo run --bin courier-demo      #   + Courier 客户端（TCP 模式）
cargo run --bin labcar-demo [seq] # AirPlay 层闭环（实验室车机）
cargo run --bin courier-air-demo <addr> [replay]  #   + 手机角色（固定信件/回放）
```

视频落盘是原始 Annex-B 流，`ffplay v.h264` 可直接播放（本机解码器的获取
方式见 AGENTS.local.md）。

## 已知问题

### vendor 偏差

vendor 代码与引入时的上游原样一致（2026-12-13：随 APK 形态移除，曾为
Android 交叉编译开的 7 处 cfg 例外已全部还原；需要时见 git 历史）。发现的上游
问题一律在调用侧绕开并记在这里：

- **`catplay_hap` 在 Linux/aarch64 下编译不过**：它的构建脚本生成的
  `openssl/asm_base.h` 只定义了 `_CET_ENDBR`，而 `chacha20_poly1305_armv8-linux.S`
  还用到 `AARCH64_SIGN_LINK_REGISTER` / `AARCH64_VALIDATE_LINK_REGISTER`
  （上游没有跑过这个目标的构建；Android 目标不走这段汇编）。
  `hardware/cross-aarch64.sh` 用 `CFLAGS_aarch64_unknown_linux_gnu` 给这两个宏
  补上空定义——与 BoringSSL 不带指针认证和分支保护时的定义一致。

1. **升级路径锁**：catplay rx 会话锁（453）拒绝配对升级——vendor 一行开关
   （`ALLOW_PAIR_SETUP_DOWNGRADE`）vs 等上游修锁语义，决策待做。
2. **手机自动恢复与换机**：热点模式已实测断电恢复、手机晚到和 S22/S25 接棒。
   `Device1.Connected` 可能仅为 LE，已知手机优先请求其 HFP AG。仅 AA 明确发出
   `USER_SELECTION` / `DEVICE_SWITCH` 时暂停主动召回 30 秒，板上假手机已验证，
   真机无线退出时是否发送该请求、无图形服务时的 HFP 可用性待测。
3. **板上性能验证范围**：aarch64 守护进程和同板实验室车机已接收 S25 双屏、音频和导航；
   高码率压测只在开发机与 QEMU 上做过，双无线并发和持续高码率下的散热待测。
4. **首连授权的自动点击只在 mock 上验证过正向路径**（用真机抓到的界面树
   做向量）：今天用到的两个车机身份都已手动授权，真机上无法重现授权页。
5. **注入到 amapilot 自绘界面的点击未生效**：车机桌面（AA 绘制）上的点击
   正常，但 amapilot 地图上的搜索按钮对注入的点击没有反应，原因未查。
6. **视频回放收尾**：发送队列清空不代表车侧收齐。`video_replay` 保留事件源直到
   实验室车机收到全部帧，再结束屏幕流；提前关闭会截断在途帧。
7. 模拟器 AA 17.8 的 head unit server 可由服务 intent 免 UI 直启（须
   `adb root`；见「AA 侧」与 AGENTS.local.md）。
8. **实车连线范围**：BMW 已走通 iAP2 交付凭据、Bonjour 邀请、主屏和旋钮。蓝牙和
   AirPlay 使用同一 `AAC_IAP2_DEVICE_UUID`；`requestUI` 后须通告屏幕归属。`0x5203`
   只停导航，不拆媒体。自动首配、完整冷启动、HEVC 解码及停订后媒体稳定性待实车复测。
   实车出图基线为 1920×558。主屏用 `AAC_VIDEO_MODE=auto`，**无自动降档**（2026-12-26
   起移除）：手机编码器给不出所选档位时不再退到 1920×558，需手动 `AAC_VIDEO_MODE=h264`
   限制；仅在车机明确启用 HEVC 后才声明超过 1080p 的编码画布——例外是 `--native-avc`
   转码构建：2732×794 非 HEVC 车机唯一档为 4K HEVC → 板端转码 1:1 交付，转码器不可用
   即无画面，不退信箱档。不裁 AA 自带的卡片留白。
9. **HUD 的车道指引拿不到数据**：手机发来的导航数据不含车道（见「AA 侧」）。
   要让 HUD 显示车道箭头，要么查清 AA 在什么条件下才发车道，要么让 amapilot
   把车道写进能过 AA 的文本字段。车机的 HUD 是否画车道也尚未在真车上确认。
10. **仪表显示待实车验收**：BMW 启用 `AltScreen`，有 1920×900、1930×716 两个副屏描述。
    多个候选时只选唯一标为 `Instrument Cluster` 的显示。仪表视频仍为固定档位的 H.264，
    尺寸适配和实际显示待测。用 `AAC_MAIN_ONLY=1` 且不传 `--cluster-display` 可隔离副屏。
11. **转发遇到慢车机时会丢事件**：AA 侧到车机会话的通道有容量上限（64），
    满了就丢弃（画面跳帧、声音断续），不让数据在内存里堆积。真实车机上的
    表现未测。
12. **车机中途接入时补发的完整路线信件只在实验室车机上验证过**：车机会话一开始
    转发就请手机会话重发一封完整的（见「AA 侧」），实验室车机在导航进行中接入时
    收到的第一封就是它。真车收到这样一封时会不会正常显示，没有测过。

## 构建与调试环境

> **本机特有信息已按两级收集**（规范与 amapilot 仓库一致）：
> - **AACourier 专属** → `AGENTS.local.md`（gitignored，本机独有，勿提交勿
>   同步）：Rust 工具链（rsproxy 镜像、protoc 路径）、Android SDK/AVD
>   （`amapilot_test`）、AA head unit server 的 UI 解锁流程、DHU gdb 断点
>   技术、参考仓库本地路径（aasdk-ref/aaproxy-ref/amapilot）等。加载机制：
>   根目录 `opencode.json` 的 `instructions` 引用该文件——本机存在则随
>   AGENTS.md 一并自动加载，其他机器/CI 缺失即跳过，零副作用。
> - **机器级跨仓库** → 全局 `~/.config/opencode/AGENTS.md`（仅本机，所有
>   仓库生效）：WSL2/KVM、clash 代理、镜像、unzip/pip 垫片、识图 subagent
>   （vision）等。
> 模拟器 + AA + amapilot 全链路搭建（AVD、AA 17.9 priv-app、连接链）见
> amapilot 仓库 `docs/SIM_ENV_SETUP.md`（两仓共用同一台模拟器）。
