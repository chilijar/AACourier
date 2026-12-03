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
| W4 控制隧道 | iAP2 控制会话在 AirPlay RTSP 连接内的隧道承载（RGI 信件的无线通路） | catplay iap2_session（"AirPlay RTSP transports" 注释） | **挂钩已实测触发**（labcar `open_iap2` 每次 SETUP 探测；catplay `init_iap2` → `CsmRemote::airplay()` + `IApSendMessage` 转发为参照），接线待做 |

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
