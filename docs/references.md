# 参考资料与证据日志

> 置信度标注：[实证] = 有实车/实测/反编译级证据；[文档] = 协议文档级；[报道] = 媒体/论坛报道；
> [推断] = 本项目分析推断，待验证。
>
> **许可证与来源核查（2026-12-03 完成，网络恢复后实测各仓库 LICENSE 与代码头）**：
>
> | 仓库 | 声称 | 实际 | 可用性结论 |
> |---|---|---|---|
> | `carplayd`（lvalen91） | 公有领域（Unlicense 式声明） | Rust clean-room 自述成立，无 Apple 代码头；**含设备级验证的 RGI 接收实现** | **完全自由，可商用可闭源**：mock 车基座与 RGI/iAP2 层代码可直接采用；其 docs 为自由协议知识 |
> | `mib2q-carplay-rgi` | GPL-3.0-or-later（README License 章节） | 属实；NOTICE.md 列第三方物料 | 文档（协议事实）可自由用于实现；**代码引入则该组件须 GPL 开源**；内部工具（mock 车等不分发物）随便用 |
> | `catplay-labs/catplay` | 无 | **根目录无 LICENSE 文件，README 无许可条款**（严格意义上默认保留权利） | **最终决策（2026-12-03）：不与任何方签署协议，按开源使用；本项目完整开源**。残余法律模糊性已知悉并存档 |
> | `45clouds`/`signalius` WirelessCarPlay | MIT | **核心源码是 Apple MFi SDK 泄漏**（`source/Sources/AirPlayCommon.h` 头部注明 "Apple CarPlay Communication Plug-in…MFi Licensee" 条款），MIT 标签对苹果代码无效；随附 PDF（iap2.pdf/carplay.pdf 等）为 MFi 机密规格 | **产品禁用**；不建议作为商业项目的规格来源（含 PDF）；仅作现象级参考 |
> | `AllPlay`（unmetdecade） | GPL-3.0 | 属实 | mock 车备选（GPL，内部工具可用） |
> | `ludwig-v` 盒子固件 RE | GPL-3.0 | 属实 | 参考 |
> | `ftojke` BMW HUD | PolyForm Noncommercial 1.0.0 | 属实（禁商用） | 仅行为参考，禁代码引入 |
>
> 分档原则：文档级参考（协议事实，不受版权约束）→ 自由实现参考（carplayd 代码可抄）→ 受限参考（GPL/无证，只看不动）→ 禁用（Apple 泄漏/NC）。
> 商业产品的代码来源链条保持干净：carplayd（公有领域）+ mib2q 文档（事实）+ 自研；涉及法律定性的最终判断留给公司法务。

## 1. 关键仓库

| 仓库 | 角色 | 对本项目的用途 | 许可证 |
|---|---|---|---|
| `lvalen91/carplayd` | Pi 有线车机（Rust，clean-room，**含 RGI 接收 + 无线研究**） | **mock 车基座定案**（视频/触摸/音频/导航元数据窗口全已设备验证，RGI 桩 delta 极小）；RGI/iAP2 层代码可自由用于产品；`docs/17_NOW_PLAYING_NAV_METADATA.md` 与 `23_APPLE_AUTHORITATIVE_SPEC.md` 为自由协议规格来源；`19/21/22` 为无线研究 | 公有领域（来源干净） |
| `luka-dev/mib2q-carplay-rgi` | Audi MHI2Q 车端 mod（RGI + altScreen 全家桶） | **协议文档主来源**（docs/ 按 iOS 26.6 反编译标注符号地址）；`rgd_tlv.h` TLV 定义（事实） | GPL-3.0+（代码引入须开源；文档事实自由） |
| `catplay-labs/catplay` | CarPlay 协议 Rust 双角色实现（tx/rx gadget，USB+BT/WiFi，iAP2/AirPlay/FairPlay/MFi 自零实现） | **产品 tx 栈基座（2026-12-03 决策：按开源使用，自建公开仓）**：无线手机角色、视频/音频流、FairPlay 全套直接引入 | 无 LICENSE（按开源决策使用，残余模糊已知悉） |
| `45clouds`/`signalius` WirelessCarPlay | Pi 无线转接（同 Carlinkit 架构） | 随附 MFi 规格 PDF 与 Apple SDK 泄漏源码；**产品禁用**，规格来源不建议 | MIT 标签无效（Apple 泄漏代码） |
| `ftojke/BMW-iDrive6-CarPlay-HUD` | BMW NBT Evo ID6 车端 mod（RGI → HUD/KOMBI） | `iap2_ident.cfgfrag`（Identify 声明格式）；RGI 车端消费参考 | PolyForm Noncommercial（禁商用，仅参考） |
| `unmetdecade/AllPlay` | 车机侧 CarPlay 接收器（C++17，AirPlay RTSP/iAP2/USB/TLS） | mock 车备选 | GPL-3.0 |
| `ludwig-v/wireless-carplay-dongle-reverse-engineering` | Carlinkit 盒子固件逆向（固件解包/重打包） | 黑盒 recon 参考 | GPL-3.0 |

## 2. mib2q 关键文档路径（协议规格索引）

```
docs/cluster-and-rgi/
  IAP2_ROUTE_GUIDANCE_TLVS.md      # RGI 消息/TLV 全表（本文档主源）
  RGI_AND_BAP_BRIDGE.md            # RGI 到仪表/HUD 的车内链路、消息白名单机制
  THIRD_PARTY_NAV_APPS.md          # iOS 侧字段来源链（CPRouteGuidance/CPManeuver）、高德/Waze 实证
  MANEUVER_MAPPING.md              # 机动映射与源补偿栈（含高德 CP28/29/30 纠正）
  LANE_GUIDANCE.md                 # 车道事件模型/窗口/时序
  HUD_RENDERER.md                  # HUD 渲染分工（风挡 HUD 自有固件画图标，手机零像素）
  CARPLAY_FEATURE_SURVEY.md        # stock 能力盘点 + 车→手机通道（NMEA/车速/外温/NowPlaying）
  IAP2_COMMUNICATIONS.md           # 通话类消息（Identify/订阅模式参照）
docs/altscreen-and-video/
  ALTSCREEN_CLUSTER_VIDEO.md       # altScreen 握手全链（/info 声明、SETUP enabledFeatures、stream 111）
  CARPLAY_FEATURE_SURVEY.md        # 能力分层与后续可加项
hook/routeguidance/rgd_tlv.h       # TLV 宏定义（实现级）
hook/iap2_ident.cfgfrag（ftojke）  # Identify 声明片段格式
```

## 3. 证据日志

| # | 事实 | 置信度 | 来源 |
|---|---|---|---|
| 1 | AA 协议携带 Trip 元数据与 cluster 显示两路能力；DHU 2.1 可模拟 | 实证 | 本地 `map_on_android_auto/AGENTS.md`（DHU instrumentcluster 窗口、[display:cluster] 三窗口实测） |
| 2 | RGI 消息族 0x5200-0x5204 与全部 TLV 语义 | 文档 | mib2q IAP2_ROUTE_GUIDANCE_TLVS.md（iOS 26.6 23G71 accessoryd 反编译 ground truth） |
| 3 | RGI 纯语义无图片、无证书/entitlement 校验、第三方 App 可 opt-in | 文档+实证 | mib2q THIRD_PARTY_NAV_APPS.md；高德 iOS owner 确认可用、Waze 因未 opt-in 发 0 |
| 4 | altScreen（stream 111）握手链与 uuid 选择规则 | 文档 | mib2q ALTSCREEN_CLUSTER_VIDEO.md（AirPlaySender/CarKit 符号级） |
| 5 | 双屏 CarPlay 2019（iOS 13）引入，实车：Polestar/Volvo/BMW 部分 | 报道 | 9to5Mac 2024-02-20 |
| 6 | iOS 17.4 为支持车型加"仪表新体验"（Apple Maps maneuver cards） | 报道 | 9to5Mac / MacRumors 2024-02 |
| 7 | Polestar 2：真 iPhone 有线才显示仪表地图，转接盒不触发 | 实证 | Polestar Forum（"If the connection is via an adapter then the behavior you're describing is as expected"） |
| 8 | Audi MIB2 / BMW ID5/6 的 HUD/仪表 RGI 渲染需车端 mod | 实证 | mib2q / ftojke 项目存在本身（stock 消息白名单不含 RGI，渲染桥为 mod 注入） |
| 9 | Mercedes MBUX：CarPlay 导航偶现于仪表/HUD（原生，机制待判 RGI or 视频） | 报道 | r/mercedes_benz 车主报告（时有时无，疑优先级 bug） |
| 10 | CarPlay Ultra：2026-11 仅 Aston Martin 实际交付，13 品牌承诺中；奔驰/奥迪/沃尔沃/Polestar/BMW 未加入 | 报道 | thetechhacker 2026-11-25、stuff.tv 2026-06 |
| 11 | 供应商栈不计划支持 HUD（本项目黑盒） | 实证 | 供应商答复（2026-12） |
| 12 | RGI 在无线 CarPlay 承载下照常工作 | 推断 | 无公开实证；列为验证项 |
| 13 | 车端对缺字段容忍（距离-1、junctionType=0、高亮角缺席） | 实证 | mib2q 文档逐条记录（Google Maps / 高德 iOS 案例） |
| 14 | CarPlay 会话车→手机方向：NMEA（含航位推算、中国 CNMEAProvider）、轮速 PASCD、续航、外温、NowPlaying | 文档 | mib2q CARPLAY_FEATURE_SURVEY / VEHICLE_DATA_TO_PHONE |
| 15 | 目标车（BMW MGU）真 iPhone 无线 CarPlay：HUD 出箭头（Apple Maps 与高德 iOS 均亮） | 实证 | 本项目判据实测（2026-12-03） |
| 16 | 盒子（供应商栈）AA→CP 同车无 HUD 箭头 | 实证 | 本项目判据实测（2026-12-03）；与 Polestar 论坛 adapter 观察、供应商"不支持 HUD"答复互证 |
| 17 | 判据收官：机制=RGI 元数据、无线承载通过、车机不挑内容源、缺口收敛在盒子端发送器 | 实证 | 15+16 综合（2026-12-03），目标车 BMW MGU 世代 |
| 18 | catplay 仓库无 LICENSE 文件（README 亦无许可条款） | 实证 | 2026-12-03 直查仓库；默认保留所有权利，产品引入需作者授权 |
| 19 | WirelessCarPlay（45clouds/signalius）核心源码为 Apple MFi SDK 泄漏（AirPlayCommon.h 等），MIT 标签无效；随附 PDF 为 MFi 机密规格 | 实证 | 2026-12-03 抽查代码头（"Apple CarPlay Communication Plug-in…MFi Licensee"） |
| 20 | carplayd 为公有领域 clean-room，且已设备级验证 RGI 接收（0x5200 订阅/0x5201/0x5202 解析/元数据窗口展示） | 实证 | carplayd README + docs/17（2026-07-06 device-verified） |
| 21 | 0x5202 机动消息在路线起点为"约 6 条不同机动步骤"的突发流（非单值增量）；接收端用"5 秒窗口内距离最小者胜"汇聚 | 实证 | carplayd docs/17 实测记录；发送端应复刻 burst 语义 |
| 22 | Apple CarPlay Simulator 真实存在且内嵌于 Xcode 生态；carplayd 从其解码出权威协议规格（`docs/23_APPLE_AUTHORITATIVE_SPEC.md` + 生成的 spec 常量模块） | 实证 | carplayd 2026-07-08 状态记录；回填此前"官方模拟器待核实"项 |
| 23 | 5277 连接方向：AA App 为 TCP 服务端（监听 localhost:5277），车机端为客户端 | 实证 | 用户既有抓包链路（map_on_android_auto AGENTS.md：DHU→代理:5278→adb forward:5277→手机 AA App） |
| 24 | AA 无线调试开关常驻：开一次后连 DHU 免配置自动连 | 实证 | 用户 DHU 日常（2026-12-03） |
| 25 | AA App 车内自唤醒：CarPlay-only 车机蓝牙触发"尝试连接 AA"弹窗（= 找车机状态）；接入后弹窗消失可作成功指示 | 实证 | 实车观察（2026-12-03） |
| 26 | BMW 第二设备纯无线 CarPlay 添加可行（真 iPhone 已配对在先，我方手机为第二设备） | 实证 | 用户确认（2026-12-03） |
| 27 | WifiNetworkSpecifier 批准行为（模拟器 AOSP 34）：前台弹窗批准一次；批准绑定请求生命周期（进程重启/请求死亡后需重批）；后台发起静默秒拒；存活请求内重发免弹窗 | 实证 | experiments/wifi-probe/ 实测（2026-12-03），详见 RESULTS.md |
| 28 | 无线 CarPlay 发现/配对信道为**经典蓝牙 RFCOMM**（非 BLE GATT）：EIR UUID 广播 + SDP + channel 19 + CoD 0x020040；iAP2 会话骑 RFCOMM 流（与 USB/TCP 同构） | 实证 | catplay bluetooth/catplay_bt/src/iap2.rs（与真 iPhone 互操作的实现） |
| 29 | WiFi 凭据交接协议：手机 0x5702（空体）请求 → 车机 0x5703（SSID/密码/安全 0-2/信道）应答；识别声明 param 24 必须与 param 17 成对（否则 iPhone 0x1D03 拒绝） | 实证 | catplay catplay_csm 消息定义 + rx 配件实现 + docs/22 设备实证；本项目 iap2::wifi 已实现并闭环 |

## 4. 概念备忘

- **盒子的角色双面性**：对手机是 AA 宿主（head unit 角色，可自主声明显示器，DHU 同款机制）；对车是 iPhone（发送方，渲染内容由盒子决定，车机只管收）。一切可行性推导的基点。
- **RGI 必须寄生主 CarPlay 控制会话**：一条 USB gadget 通道一个 iAP2 说话者 → 黑盒旁挂不可行 → 换栈。
- **iPhone 角色无 MFi 义务**：MFi 认证是配件（车机）→ 手机方向。
- mib2q CN 固件版本支持（MHI2Q_CN_AUG22_K1004/K1404）佐证中国 Audi MIB2 存量存在，但其车端 mod 属另一产品形态。

## 5. 待办

- [x] 开源策略定案（2026-12-03）：**不签署任何协议，仓库完整开源**；许可证选型定论见下
- [x] catplay 使用决策（2026-12-03）：按开源使用，不另行沟通
- [x] 许可证核查完成（2026-12-03），结论见顶部表格与证据 #18-#22
- [x] 判据测试收官（2026-12-03），证据 #15-#17 已入日志

**仓库许可证选型定论：整仓 GPL-3.0**（完整开源策略下的一致选择）：
- 可合法吸收 mib2q 的解析器与测试夹具（GPL-3.0+ 传染方向一致）
- carplayd 公有领域代码与 GPL 完全兼容
- catplay 无上游许可证，整仓 GPL 与否都不改变其法律状态（残余模糊已接受）
- 自有代码（映射层/数据源适配器/Android 集成）随仓 GPL-3.0
- 商业模式不受影响：开源软件 + 闭源硬件销售是成熟组合（硬件本身不分发软件源码义务之外的义务）
