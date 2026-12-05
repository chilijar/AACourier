# 真车实验 runbook（1c 真车收尾）

> 目标：把 labcar 换成真 BMW MGU 车机，让真数据 RGI 信件点亮 HUD 箭头
> （1c 里程碑的实车交付形态）。本 runbook 是第一次实验的操作手册 +
> 判据 + 风险预案。

## 0. 前提与形态

| 项 | 形态 |
|---|---|
| 车机 | BMW MGU 世代（无线 CarPlay 已实证消费 RGI：真 iPhone 出箭头，高德 iOS 同） |
| 手机 | 开发手机（AACourier 运行设备 + amapilot 数据源同机） |
| 车机判别 | 车机蓝牙的**指纹 = PBAP（电话本访问）+ HFP**（车机来电显需
      通讯录——手表/耳机无 PBAP）。选择器自动标注"疑似车机"排序；选错
      不致命——WiFi 网络回调本身是兜底触发（只晚几秒）。蓝牙经典 MAC
      不随机化（车机恒定）→ 一次选择永久有效 |
| 连接形态 | **v2.5 APK（车机蓝牙触发）**：用户选一次车机蓝牙 →
      上车手机与车机 BT 自动回连（标准行为）→ ACL_CONNECTED（官方前台
      服务豁免）→ 预热 AA server（BT 比 WiFi 早几秒——正好并行）→
      车机 WiFi 加入（网络回调）→ mDNS → 桥自动开。**全程零操作**。
      v2.4 及以下：
AaWatcherService 常驻——
      WiFi 接入回调（车机软 AP 无上游也匹配——只看 TRANSPORT_WIFI）→
      mDNS 发现/存址探活 → server 确保（自愈）→ 桥自动开；server 意外
      死 60s 自愈重拉。开机链自动拉起 watcher。**为何不能像盒子零触发**：
      AA 17.4+ 删除了全部非蓝牙无线触发（wireless-helper 讣告实证），
      盒子靠 BT Classic SDP 配对（App 无系统权限造不了）——head unit
      server 是 17.4+ 上 App 唯一入口，自愈即自动化极限。v2.3 及以下：
② 只把参数交给
      `AaBridgeService`（前台服务，常驻通知 2s 刷状态 + 停止按钮）——
      锁屏/切走/划掉 App 均不断流；终态自清理。开机链：
      BOOT_COMPLETED → 就绪通知（FGS 直启尝试 + 通知点击兜底）→
      server 自动起 → 后台服务自动开跑（Activity 收尾后可见性归零）。
      v2.2 及以下：
SSID/PSK 在 App 配一次 →
      「申请自动入网」（WifiNetworkSuggestion 一次授权——进车范围系统自动
      连，真车凭据通常固定）→ 连上后「扫描车机」mDNS 自动发现（空地址
      点②也先自动扫）；BLE 协商 0x5703 全自动形态见 W1 待办。v2.1 及以下：
`android/build-apk.sh` 出 `app-debug.apk` → 装到手机 → 一次性：系统无障碍设置启用 "AACourier 一键启动"（App 引导跳转）+ AA 设置里解锁开发者模式（连点 Version 条目 10 次，持久）→ 每次上车：点「① 一键启动」（无障碍自动点 ⋮ → Start head unit server；真机上该服务是前台服务，仅手机重启/AA 被杀后再点）→ 手机入车 WiFi → 填车机 IP:7000 → 「② 开始」。配对状态落 app files（首配 PIN 后走快路径）。桌面形态仍可用：v1 手动 IP / v1.5 mDNS。BLE 发现/0x5703 入网（W1/W2）后续接入 |
| 工具 | 本仓 `courier-live-demo --car`（真车模式已就绪：catplay 全栈引导 + run_live 真数据隧道） |

## 1. 实验前检查单

1. **车机侧**：
   - CarPlay 已启用（手机曾连过真 iPhone——确认 RGI 消费能力：HUD 出过箭头）
   - 车 WiFi 网络可用（或热点形态）；记下车机 IP（车机网络信息页 / 路由器后台）
   - 已配对的 iPhone 建议**忽略/关闭蓝牙**（多设备共存干扰：车机可能优先连 iPhone）
2. **手机侧**（实验机，非日常机）：
   - amapilot 已装（高德 key 可用）
   - AA head unit server 已开（首连授权已过——详见 `AGENTS.local.md` 的 UI 解锁链）
   - `adb forward tcp:5278 tcp:5277` 在
   - 手机与车机同网段（ping 车机 IP 通）
3. **本机**（WSL 开发机）：
   - `cargo build --workspace` 全绿
   - 模拟器/adb 链路就绪（aahost 数据源需要）

## 2. 实验流程

### 2.1 数据源就绪（amapilot 导航）

手机上把导航跑起来（TBT 界面出现）：

```bash
# GPS 注入到导航起点附近 + 分享 intent 设目的地（车机连接后走 CarRouteStarter）
adb shell am start -n com.amapilot/.share.ShareReceiveActivity \
  -a android.intent.action.SEND -t text/plain \
  --es android.intent.extra.TEXT "https://uri.amap.com/marker?position=<lng>,<lat>&name=X"
```

> 注意：真车模式下 amapilot 的 CarApp 会话需要 AA 宿主（aahost）先连接
> （授权链/焦点宣告/车机选路流程见 wireless-protocol.md §8.5）。

### 2.2 启动全链

```bash
# 触摸点击通道（车机选路行的提交等）
touch /tmp/opencode/tapfile-real

# v1 手动 IP：
AATAPFILE=/tmp/opencode/tapfile-real \
  ./target/debug/courier-live-demo --car <车机IP>:7000 127.0.0.1:5278 180

# v1.5 mDNS 自动发现（真机/直连网络形态）：
AAIFACE=wlan0 AATAPFILE=/tmp/opencode/tapfile-real \
  ./target/debug/courier-live-demo --car auto 127.0.0.1:5278 180
```

预期时序（日志判读）：

```
[live] courier 连接 <车机IP>:7000 …
[live] AirPlay 会话建立：SessionSummary { car_manufacturer: "BMW", … }   ← 真车身份
[live] 起 iAP2 控制隧道（live 真数据流，180s 收尾）…
[live] aahost 已连接（版本交换 + TLS + AUTH_COMPLETE）
[aahost] NAV 状态: ACTIVE / NAV step 机动=… / NAV 位置: 剩余 …m          ← ch6 真数据
[aahost] RGI 信件 0x5202 … / 0x5201 …                                    ← 映射产出
[live] ===== 手机侧隧道报告 ===== identified: true, subscribed: true …
```

### 2.3 首配（pair-setup）注意

首次连接车机会走 **SRP 配对**（`/pair-setup`）——**CarPlay 首配 PIN 交互**：
车机屏幕可能要求确认/显示配对码。catplay tx 的配对流有"魔法 PIN"路径
（W3 实证），若真车弹 PIN 界面按车机提示走。配对成功后 HomeKit 记录
落库（后续可用 `connect_known` 快路径——v2 接持久化存储）。

## 3. 判据（按层级）

| 层 | 判据 | 失败排查 |
|---|---|---|
| L1 AirPlay 会话 | `SessionSummary` 出现且 `car_manufacturer` 非空（真车身份） | 网络（同网段/端口 7000）；403 = 车机强制配对（走 §2.3） |
| L2 iAP2 隧道 | `identified: true`（车机发了 0x1D01 识别声明，含 RGI 能力） | 车机不发起 iAP2 DETECT——确认 CarPlay 会话完整（`subscribed` 前 `authenticated`）；车机固件不 open iAP2 控制通道则 RGI 不可达（仅视频/音频——判死刑前确认 displays > 0） |
| L3 订阅 | `subscribed: true`（车机发 0x5200——**真车的 RGI 需求声明**） | 车机声明了 RGI 但不订阅——可能需要 CarPlay 完全起来（视频流后）；检查 `recv_msgs` 报告（车机收什么） |
| L4 信件 | `letters_sent > 0`（真数据出站）+ **HUD 箭头（人眼）** | 车侧静默丢弃：对照 `identify_caps`（容量/recvmsgs 过滤已在发送侧 enforce——若仍被丢，抓车机行为差异） |
| **终点** | **HUD 出箭头/路名/距离**（真 iPhone 同款体验） | — |

## 4. 风险与预案

1. **车机不发起 iAP2 控制通道**（部分车型 iAP2 仅在特定条件开）——判据
   L2 卡住：改走 altScreen 评估（PLAN Phase 4）或确认车型固件行为。
2. **RGI 容量 profile 差异**（真车声明的容量/消息族与 labcar 不同）——
   发送侧已按 Identify 自适应（`rgi::letter_caps` enforce——recvmsgs
   过滤/字节截断/窗口裁剪）；真车声明的容量极端小则 HUD 显示退化。
3. **配对 PIN 交互失败**——catplay 的"魔法 PIN"路径与真车 PIN 形态不
   匹配：记录 wire 流（hex dump），回来在 labcar 复现（EnforcePairing
   模式）分析。
4. **多设备抢占**（iPhone 同车）：车机端忽略 iPhone；或 iPhone 关蓝牙。
5. **aa-host 侧数据断流**（模拟器环境依赖）：确保 aahost 会话先于导航
   绑定（CarApp 授权链 §8.5）；中途断流重跑（force-stop AA 重开 server）。

## 5. 记录要求（实验产出）

- 全程日志（`courier-live-demo` stdout + aahost stderr）
- 车机 Identify 的原始 0x1D01（`recv_msgs`/`identify_caps` 报告——**真车
  RGI 能力的第一手 profile**，反哺 mock 车的车型配置）
- HUD 照片（判据 L4 的人眼证据）
- 失败形态的 wire dump（hex）——回来 labcar 复现分析
