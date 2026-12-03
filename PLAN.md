# AACourier：AA→CarPlay 盒子 HUD / 仪表投射项目计划

> **项目代号 AACourier**（安卓世界往 CarPlay 世界送信的信使；中控屏画面是它送的第一类货，HUD 箭头是新增的一类）。
> **开源策略（2026-12-03 定案）：不签署任何协议，仓库完整开源，整仓 GPL-3.0**。
> 命名层次：项目 = AACourier；核心组件（tx 栈 + RGI 发送器）= **Courier**；RGI 消息族在注释/文档里的昵称 = **信件（letter）**。
> 旧目录名 carplay_pass_through 已废弃，见同名目录下的指向 README。
>
> 产品形态：手机 Android Auto → 盒子 → 车机 CarPlay 的转接盒（盒子为 full Android，含本机应用模式/高德车机版）。
> 主屏投射已量产可用。本项目为其新增 **HUD 与仪表投射**。
> 当前优先级：**HUD 元数据通路（RGI）先行**，仪表视频通路（altScreen）延后。
> 目标车（判据收官）：BMW MGU 世代（无线 CarPlay、原生消费 RGI）。

## 0. 不可回退基线（红线）

**中控屏视频显示与音频能力是产品的立身之本，任何换栈/集成阶段不得丢失或降级：**

1. 中控屏视频：AA 手机画面与本机应用（高德车机版）两模式的投屏连续性、帧率、延迟不低于现供应商栈
2. 音频：媒体播放、导航播报（与媒体混音/压低）、麦克风上行（语音助手）、通话相关行为，全链路对等
3. 触摸回传：车机屏输入 → AA/本机应用，灵敏度与现栈一致
4. 连接体验：会话建立时长、断连重连、多设备回连不劣化

由此推出的工程纪律：
- **换栈切换以"功能对等"为门槛，不以"RGI 跑通"为门槛**。Courier 栈必须先在 mock 车与台架补齐视频/音频/输入全链路并过回归，才允许上盒
- 盒子上保留**双栈可选**（供应商栈与 Courier 栈经配置/启动项切换），量产切换后仍留回退路径
- 手机直连实验（Phase 1）刻意不碰盒子上的任何东西，正是为了把"验证 RGI"与"风险基线"解耦

## 1. 核心结论（调研已完成，2026-12）

1. **数据源侧已就绪**。amapilot 的 `NavigationManager.updateTrip(Trip)`（元数据）与 Cluster Display API（仪表自绘视频）都已在 DHU 2.1 上实证，见 `~/map_on_android_auto/AGENTS.md`。
2. **CarPlay 侧协议无未知数**。RGI（iAP2 0x5200~0x5204）与 altScreen（stream 111）均有公开、反编译级的协议文档与可 fork 的开源实现。
3. **车端约束已在目标车上解除（判据收官，2026-12-03）**。BMW MGU：真 iPhone 无线 CarPlay 下 HUD 出箭头（Apple Maps 与高德 iOS 均亮）→ 原生消费 RGI、不挑内容源、无线承载无障碍；盒子（供应商栈）无箭头 → 缺口实证收敛在盒子端发送器。原生 RGI 消费者在公开车型里仍稀少（Audi MIB2、BMW ID5/6 需车端 mod），兼容矩阵的广度问题保留。
4. **供应商栈不计划支持 HUD**（已确认），且 RGI 必须寄生在主 CarPlay 控制会话里（一条会话只能有一个 iAP2 说话者），旁挂不可行 → **换掉 tx 栈是唯一路径**（代码来源分层：carplayd 公有领域为基础，catplay 视授权，详见路线决策记录）。
5. **RGI 通路硬件零增量**。消息走已有会话，量级几百字节，不新增编解码、射频、接口。不需要 MFi 芯片（盒子对车扮演 iPhone/手机侧，MFi 认证是车机配件侧向手机证明自己用的）。
6. 顺带收益：CarPlay 会话内车→手机方向自带 NMEA 定位（含航位推算、中国无 GNSS 路径）、轮速、续航、外温、NowPlaying 元数据，可作为数据反向来源。
7. **无 root 的开发手机可完整扮演无线 iPhone 角色**（BLE 客户端 + WiFi 客户端 + socket 全为用户态能力；AA 宿主的热点/P2P GO 需求在手机实验中不存在），因此端到端验证可先于盒子集成完成。

## 2. 路线决策记录

| 决策点 | 结论 | 依据 |
|---|---|---|
| HUD 机制 | RGI 元数据通路（0x5201/0x5202/0x5204），车机自绘 | mib2q/ftojke 实证；纯语义无图片、无证书校验、第三方 App 可用 |
| 仪表机制（延后） | altScreen stream 111 视频通路 | 2019 年起存在于协议；iOS 17.4 扩展；Polestar 实证车端原生、盒子普遍缺失 |
| CarPlay Ultra | 不做 | 2026-11 仅 Aston Martin 交付；模拟成本不成比例 |
| 数据源 | AA Trip 通道为正道（手机 App 旁路推送为保底） | DHU 实证 GAL 消息齐全；amapilot 为自有 App |
| 盒子栈 | **自建公开仓（完整开源，整仓 GPL-3.0），单一 Rust 工作区**：catplay crates 为基座（iAP2/AirPlay/FairPlay/USB/BT，含无线手机角色与视频/音频流）+ carplayd `carplay-metadata` crate（RGI TLV，反向适配为发送端）+ 自研映射层与数据源适配器；NDK 编译进 Android；45clouds 系（Apple SDK 泄漏）禁用；mib2q 解析器/夹具可合法吸收 | 开源策略已定；catplay 按开源使用（不签协议）；carplayd 公有领域 |
| 无线链路 | RGI 理论不受影响，需实车/联调验证 | mib2q 证据均来自 USB 有线 |
| 商用许可 | 参考代码分档处理，逐仓核查已完成（2026-12-03） | 定论见 references.md 顶部表格：carplayd 公有领域可直接商用；mib2q GPL（文档事实自由、代码仅限内部工具）；catplay 无 LICENSE（需作者授权）；ftojke 禁商用；45clouds 系 Apple 泄漏禁用 |

## 3. 阶段计划

### Phase 0：判据测试 ✅ 已收官（2026-12-03）
真 iPhone + 目标车实测结果：

| 判据项 | 结论 |
|---|---|
| HUD 出箭头/路名/距离（Apple Maps） | ✓ 车机原生消费 RGI |
| HUD 出箭头（高德 iOS，第三方源） | ✓ 车机不校验内容源，自定义 SourceName 可用 |
| 连接方式 | 无线 CarPlay → **RGI 过无线承载在本车实证** |
| 盒子（AA→CP）HUD | 无箭头 → 缺口实证收敛在盒子端 RGI 发送器 |
| 目标车 | BMW MGU 世代（无线 CarPlay） |

附带定论：高德 iOS 的"瘦字段集"（junctionType=0、无角度）在本车可渲染 → 发送器首版按高德同款字段集实现（最小合法集），见 rgi-protocol.md §9。

### Phase 1：手机直连实验 + mock 车 + 发送器原型（可全部并行）
**里程碑阶梯（实车邮递员实验，逐级加量）**：

| 级 | 发什么 | 证明什么 |
|---|---|---|
| 1a | 硬编码一条固定信件（"300 米后左转"） | 信封全通：无线配对、会话、Identify、0x5200 应答、消息格式、车机渲染 |
| 1b | 脚本化假导航（距离倒数 + 几次转弯 + 到达） | 状态机、更新节奏、车机对消息序列的接受度 |
| 1c | amapilot 真数据（旁路推送喂入） | 数据管道与字段映射，产品形态达成 |

载体：无 root 开发手机装 Courier APK（无线 iPhone 角色 + RGI 发送器），数据源 1a/1b 为内置脚本、1c 为 amapilot 旁路。**此实验先于盒子集成，验证的代码原样搬进盒子。**

配套（并行推进）：
- L0：TLV 编码器 + mib2q `rgd_tlv.c` 解析器对拍（fixture 单测）
- L1：mock 车（**carplayd 为基座**，已含 RGI 订阅/解析/元数据窗口，delta 见 mock-car-design.md §2）：可配置 Identify 容量、补 0x5203/0x5204、断言模式、HUD 窗口升级
- L2：全链路软件闭环（模拟器 amapilot → AA 宿主 → 映射 → 发送器 → mock 车），Trip 回放文件接 CI

### Phase 2：换栈集成（长杆，与 Phase 1 并行）
- 盒子 adb recon（见 docs/box-recon.md）：gadget 用户态通道、AA 视频管线落点、AA 宿主可分离性
- 向供应商索取边界文档（gadget 接口规格、AA/tx 边界、Identify 基线、无线角色行为参数）；争取原始 iAP2 注入接口（快速原型通道）
- 搭建公开仓（单一 Rust 工作区）：catplay crates（NDK 编译）+ carplayd `carplay-metadata`（RGI）+ 自研映射层；init.rc + SELinux 策略
- **视频/音频管线对接（红线项，工作量主体）**：AA 解码输出与本机应用画面 → 编码 → Courier 视频流；音频全链路（媒体/导航播报混音/麦克风上行/通话，参照 carplayd 的三通道音频架构 media/ducking/swap 与其 docs/16 麦克风上行）；触摸回传
- **对等门槛与分阶段切换**：mock 车全链路回归通过 → 台架/开发车双栈并行（供应商栈保留可切换）→ 内部灰度 → 量产默认切换，回退路径保留至少一个版本周期
- 视频管线对接（按 recon 结果决定重铺范围）

### Phase 3：实机与实车
- 形态 B（开发手机，同构 full Android）日常回归 → 形态 A（实机盒子）集成终验
- 实车：先真 iPhone 判据复核，后盒子实车联调

### Phase 4（延后）：altScreen 仪表视频
- 第二路 H.264 编解码 + AA cluster 显示声明 + stream 111
- 依赖车型支持面评估

## 4. 风险登记

| # | 风险 | 等级 | 状态/缓解 |
|---|---|---|---|
| 1 | 目标车原生 RGI 支持面窄（价值风险） | ~~高~~ 低 | **已解除（目标车）**：BMW MGU 判据收官。剩余为兼容矩阵广度问题（量产视角保留） |
| 2 | 无线 CarPlay 下 RGI 行为未实证 | ~~中~~ 低 | **已解除**：真 iPhone 无线 + HUD 箭头实证；我们的栈复刻同款行为 |
| 3 | 消息时序/窗口语义踩坑（0x5204 先于 0x5201、LRU 槽位、容量截断） | 中 | mib2q 文档已记录具体行为；mock 断言覆盖 |
| 4 | 盒子会话所有权结构未知（无线角色 BLE/WiFi 被供应商哪一层把持 → 决定"纯 APK / priv-app / 自建镜像"三档落点） | 中 | recon 第一优先；向供应商要边界文档；手机实验先行绕开 |
| 5 | ~~catplay 无 LICENSE~~ | ~~中~~ 已关闭 | 决策：自建公开仓按开源使用 catplay（2026-12-03），开源义务无成本；残余模糊（其仓库无 LICENSE 文件）已知悉。45clouds 系（Apple 泄漏）禁用不变 |
| 6 | iOS/车固件行为漂移 | 低 | 发送端是我们自己的，按"真 iPhone 行为"复刻并维护兼容矩阵 |
| 7 | 换栈过程中丢失主屏视频/音频基线（红线） | 中 | 切换以功能对等为门槛而非 RGI 跑通；双栈可切换保留回退；分阶段灰度；基线指标先行采集（verification.md §7）；手机实验不触碰盒子，验证与风险解耦 |

## 5. 当前待办

- [x] Phase 0 判据测试（2026-12-03 收官，结论见上）
- [x] 开源策略定案（2026-12-03）：不签协议、完整开源、整仓 GPL-3.0
- [x] catplay 使用决策（2026-12-03）：按开源使用，不另行沟通
- [ ] Phase 1a：Courier 发送器最小实现（固定信件：catplay tx + carplayd RGI crate 反向适配）+ 无线手机角色连真车
- [ ] 盒子网络 adb 开通，跑 docs/box-recon.md 清单（重点：会话所有权结构）
- [ ] 向供应商发出文档/接口索取清单（box-recon.md 末节，草稿已备）
- [ ] L0 对拍工程搭建（carplayd `carplay-metadata` crate + mib2q fixture 语义对拍）

## 6. 文档索引

| 文档 | 内容 |
|---|---|
| docs/rgi-protocol.md | RGI 协议契约：消息、TLV、状态机、时序、车端容忍边界 |
| docs/aa-to-rgi-mapping.md | AA Trip → RGI 逐字段映射规格 + 发送器状态机 |
| docs/mock-car-design.md | mock 车设计：协议栈分层、基座选型、RGI 桩 delta、MFi/无线/TCP 模式 |
| docs/verification.md | 验证计划：测试金字塔、mock 车要点、盒子三形态、CI |
| docs/hardware.md | 硬件要求：基线、RGI 零增量、altScreen 预留、车端条件 |
| docs/box-recon.md | 盒子侦察：adb 提取清单、mock 车探测、供应商索取清单 |
| docs/references.md | 参考仓库与文档、证据日志、置信度与许可证 |
