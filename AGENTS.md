# AI 开发指南

## 项目上下文

项目代号 **AACourier**（安卓世界往 CarPlay 世界送信的信使；中控屏画面是它送的
第一类货，HUD 箭头是新增的一类）。使命：让 AA→CarPlay 转接手机 App 获得 CarPlay
的**导航元数据通路**——设备扮演 iPhone 角色，向车机的 iAP2 会话发送 Route Guidance
（RGI，0x5200–0x5204）消息，使车机 HUD/仪表渲染转向指引；数据源来自 Android 侧
（Android Auto Trip，正道 = 本机 aa-host 直达）。

命名层次：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= **Courier**；RGI 消息
族在注释/文档里的昵称 = **信件（letter）**。

当前阶段：Phase 1c——真数据上 HUD（aahost 收 amapilot Trip → Trip→RGI 映射 →
AirPlay 隧道发真数据信件）。1a（固定信件）/1b（假导航回放）已实验室闭环。

## 技术栈

- Rust 单一 cargo workspace（edition 2021），整仓 GPL-3.0-or-later
- 三源合成：catplay crates（CarPlay 协议基座，vendor/ 目录）+ carplayd
  `carplay-metadata`（RGI TLV，公有领域，反向适配）+ 自研（aahost/映射层/隧道）
- prost（protobuf 编译，aahost 的 AA 控制消息）
- rustls（aahost TLS 隧道，aasdk 开发证书）
- 部署形态：手机 App 优先（无 root 纯 APK，cargo-ndk 编译 aarch64）；盒子为
  Phase 3 回归形态（同一代码库）

## 项目结构

```
crates/
├── rgi/       # RGI 信件编码：语义模型（types/letter/msg）、TLV 构造
│              #   （NUL 终止字符串）、固定信件、假导航回放脚本（script.rs）
├── iap2/      # 信封：链路层（link.rs：SOP 成帧/校验/seq-ack/SYN，真机抓包
│              #   向量对齐）+ CourierSession 状态机（session.rs：流式收包/
│              #   DETECT 容忍/0x5200-0x5203）+ identify/wifi（0x5702/0x5703）
├── aahost/    # AA 宿主（"车机"角色，连本机 5277）：
│              #   wire.rs（AA 信封成帧）、proto.rs（prost 编译的 aasdk
│              #   protobuf 子集）、session.rs（会话状态机：版本→TLS→
│              #   AUTH_COMPLETE→SDR→通道开→AV/音频焦点）、input.rs（
│              #   反向输入 ch3 编码：Touch/Key 双族）、video_pipeline.rs
│              #   （ch2→VideoEvent 纯管道）、nav_pipeline.rs（ch6→信件
│              #   纯管道）、certs/（aasdk 开发证书）、fixtures/（DHU SDR
│              #   + nav/video 回放序列）
├── airplay/   # W3/W4 集成层：client（AirPlay 手机角色会话）、labcar（实验室
│              #   车机）、input（HID 报文解码：触摸/dpad → InputEvent）、tunnel（AirPlay 会话内的 iAP2 控制隧道：识别/
│              #   认证/订阅/信件投递 + run_script 假导航回放）
├── testcar/   # 假车机：TCP 车机角色（握手→订阅→信件逐项语义校验→停订）
├── refcar/    # 参照车机：carplayd 对拍，接受我们的完整协议栈
├── courier/   # Courier 客户端：TCP 实验室模式 demo
└── vendor/    # catplay 树（路径依赖，exclude 出测试面）+ carplayd 元数据
```

文档索引见 README.md / PLAN.md §7；总计划与决策记录在 PLAN.md。

## 关键协议事实（结论速查，全部实证）

### AA 侧（aahost ↔ 手机 AA App）

- **5277 连接方向**：AA App 是 TCP 服务端（监听 localhost:5277），车机端是
  客户端。aahost 经 `adb forward tcp:5278 tcp:5277` 连入。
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
- **ch2 视频 DATA 体**（剥 2B msg_id 后）= `[8B 呈现时戳 µs BE][Annex-B 一帧]`
  （aa-proxy overlay.rs 全消息坐标 [2..10]/[10..] 减 2；时戳=模拟器 uptime
  实证）——剥 4B 会让杂讯杀 catplay 屏幕流，剥 10B 会让 keyframe 判定恒
  false（起始码被吃）。CODEC_CONFIG(0x0001) 体 = 纯 Annex-B SPS/PPS。
- aahost 当前 SDR 为 **DHU 重放模式**（fixtures/dhu-sdr.bin，623B gdb 实抓），
  自构造 SDR 是待办。
- 手机服务器失败会话后**楔死**——重连前必须 force-stop AA App 重开 head
  unit server。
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
cargo test --workspace            # 全仓测试（当前 151 项）
cargo run --bin testcar           # iAP2 层闭环（假车机）
cargo run --bin courier-demo      #   + Courier 客户端（TCP 模式）
cargo run --bin labcar-demo [seq] # AirPlay 层闭环（实验室车机）
cargo run --bin courier-air-demo <addr> [replay]  #   + 手机角色（固定信件/回放）
cargo run --bin aahost-demo 127.0.0.1:5278        # AA 宿主连真机（模拟器）
```

## 已知问题

### vendor 偏差登记（Android 支持——上游可移植，待提 PR）

零 vendor 改动原则因 **APK 交叉编译**（aarch64-linux-android）开了 3 处
最小 cfg 例外（全部带就地注释，均可上游）：

| 位置 | 偏差 | 理由 |
|---|---|---|
| catplay_ring `ring_storage.rs` | `shm_open_unique` 排除 android；`memfd_create_unique` 并入 android；调用点同 cfg | Android 无 POSIX shm（libc 绑定缺）；memfd 有绑定（API 30+，低版本优雅退化 MirroredVec） |
| catplay_bonjour `mdns_backend.rs` | `create_netlink_listener` 在 android 返回 Unsupported | libc 的 android 绑定无 RTMGRP_*；调用侧本就按 Err 宽放（mDNS reconcile 退化） |
| （无第三处——fdk-aac-sys 的 AOSP 私有头经 `android/shim/log/log.h` 垫片 + CXXFLAGS -I 注入解决，未动 vendor） | | |


1. **1c 卡点**：aahost 的 AV Config(0x8003) 应答格式待精修（对齐 DHU gdb
   实测 `80 03 08 02 10 02 18 00` 逐通道变体）→ 视频流启动 → CarApp 框架
   激活 → ch6 收 Trip。
2. **升级路径锁**：catplay rx 会话锁（453）拒绝配对升级——vendor 一行开关
   （`ALLOW_PAIR_SETUP_DOWNGRADE`）vs 等上游修锁语义，决策待做。
3. 模拟器 AA17 车机屏 y400-480 = 宿主底部 dock；AA 17.8+ 无
   DeveloperHeadUnitNetworkService，head unit server 走设置页 UI 解锁（详见
   AGENTS.local.md）。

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
