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
⑦ 会话     AirPlay RTSP over WiFi：/info → SETUP → 流协商（FairPlay 加密）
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
| W3 AirPlay 会话 | mDNS/Bonjour 发现车机 → `/info` → SETUP 协商 → FairPlay 握手 → 流建立 | catplay `catplay_carplay`/`catplay_fairplay`/`catplay_bonjour`（引入级工作，工程主体） | **基座已引入**（vendor/catplay 全树 33 crates 编译通过；crates/airplay 集成层骨架就位，API 地图见其 lib.rs） |
| W4 控制隧道 | iAP2 控制会话在 AirPlay RTSP 连接内的隧道承载（RGI 信件的无线通路） | catplay iap2_session（"AirPlay RTSP transports" 注释） | 依赖 W3 |

W3/W4 是无线角色的工程主体（catplay 对应 crate 的引入与适配）；W1/W2 相对轻
（平台 API + 已有会话层）。
