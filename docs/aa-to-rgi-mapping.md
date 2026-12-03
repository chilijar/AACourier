# AA Trip → RGI 逐字段映射规格

> 数据源：amapilot 经 AA 协议推给盒子 AA 宿主的 Trip 数据（`NavigationManager.updateTrip(Trip)`，
> 即 `auto/TripPusher.kt`，字段语义以 androidx.car.app.navigation.model 为准）。
> 目标：RGI 发送器构造的 iAP2 0x5201/0x5202/0x5204 消息（协议见 rgi-protocol.md）。

## 结论

- 0x5201 的 22 参数：**全覆盖**（2 个为发送端自定，4 个有意忽略，其余直映）
- 0x5202：覆盖率约 85%（角度与 ExitInfo 无来源，按车端兜底案例省略）
- 0x5204：**可转换**（象征方向 → 角度，8 车道恰好等于车端原生容量）

## 1. Trip → 0x5201（RouteGuidanceUpdate）

| AA 源（TripPusher 已推） | RGI TLV | 转换规则 |
|---|---|---|
| `Trip.currentRoad` | 0x0003 CurrentRoadName | 按 maxCurrentRoadNameLength 截断 |
| 目的地名称 | 0x0004 DestinationName | 截断同上 |
| `Destination.estimatedTimeOfArrival` | 0x0005 ETA | epoch 秒 |
| `Destination.remainingTime` | 0x0006 TimeRemaining | 秒 |
| `Destination.remainingDistance` | 0x0007 DistanceRemaining | 米（取整） |
| 当前 Step 的 `distance` | 0x000A DistToNextManeuver | 米；沿用 TripPusher 距离阶梯 |
| `currentManeuverIndex` + Step 总数 | 0x000D/0x000E | 转成车端 slot 索引列表 + 计数；窗口 ≤ maxGuidanceManeuverStorageCapacity |
| `navigationStarted/Ended`（TripPusher 记账） | 0x0001 state | 1 / 0 |
| `NaviSession.recalculating` / `Trip.Builder.setLoading(true)` | 0x0001 state | 3 LOADING 或 5 REROUTING（20s 超时兜底逻辑同构沿用） |
| 到达事件 | 0x0001 state | 2 ARRIVED |
| 盒子 AA 导航前台（盒子自感知） | 0x000F visibleInApp | 前台 1，否则 0（语义是"UI 在前台"，不是路线活跃） |
| 无 AA 对应（自定） | 0x0013 SourceName | "Amapilot"（高德 iOS 证明自定义源名可行；车端用它选补偿栈，无需仿冒 Apple） |
| 无 AA 对应（自定） | 0x0014 SourceSupportsRG | 恒 1 |
| （可选）目的地时区 | 0x0015 | 可省 |
| 车道事件计数/当前索引 | 0x0010/0x0011/0x0012 | 由车道管线维护（§3） |
| DisplayString/Units 类（0x08/09/0x0B/0x0C） | 有意忽略 | 车端按本地 locale 格式化 |

## 2. Step → 0x5202（RouteGuidanceManeuverUpdate）

| AA 源 | RGI TLV | 转换规则 |
|---|---|---|
| 机动在列表中的序 | 0x0001 Index | 全局递增索引（不复用），车端 LRU 32 槽 |
| cue 兜底文本 | 0x0002 Description | 截断至 maxManeuverDescriptionLength |
| `Maneuver.getType()` | 0x0003 Type | 枚举映射，见 §2.1 |
| 机动后路名（`Step.roads` 后段） | 0x0004 AfterManeuverRoadName | 截断 |
| Step 间距离 | 0x0005 | 可发 -1（Google Maps 同款） |
| 中国大陆 | 0x0008 DrivingSide | 右行 |
| 无 AA 对应 | 0x0009 JunctionType | 发 0（高德 iOS 同款；环岛语义车端补偿栈已处理 CP28/29/30 案例） |
| 无 AA 对应 | 0x000A/0x000B 角度 | 省略 |
| 无 AA 对应（高德出口名在 App 内有，Trip 不携带） | 0x000D ExitInfo | 省略（损失仅限部分车出口牌渲染） |
| 车道事件关联 | 0x000C | 按车道管线窗口语义填 |

### 2.1 机动类型映射（AA `Maneuver.TYPE_*` → RGI 0..53）

大部分同名直映。本项目已有两跳映射经验（AMap 图标 → AA，见 `map_on_android_auto/navigation/ManeuverTypes.kt`），这是第三跳：

| AA Maneuver.TYPE_* | RGI |
|---|---|
| INVALID / UNKNOWN | 255 NOT_SET（部分车整条跳过，走 cue 兜底，沿用现有策略） |
| DEPART | 11 START_ROUTE |
| DESTINATION | 12 ARRIVE_AT_DESTINATION |
| STRAIGHT | 3 |
| TURN_LEFT / TURN_RIGHT / TURN_NORMAL_LEFT / TURN_NORMAL_RIGHT | 1 / 2 |
| TURN_SHARP_LEFT / TURN_SHARP_RIGHT | 47 / 48 |
| TURN_SLIGHT_LEFT / TURN_SLIGHT_RIGHT | 49 / 50 |
| FORK_LEFT / FORK_RIGHT | 13 KEEP_LEFT / 14 KEEP_RIGHT |
| MERGE_LEFT / MERGE_RIGHT / MERGE_NORMAL_LEFT / MERGE_NORMAL_RIGHT | 13 / 14（或按角度 47/48） |
| U_TURN_LEFT / U_TURN_RIGHT | 4 |
| ROUNDABOUT_ENTER / ROUNDABOUT_EXIT / ROUNDABOUT_ENTER_EXIT | 6 / 7（AA 出口序号信息 RGI 需 junctionType=1 配套，与高德 iOS 的 0 冲突时以车端实测为准） |
| 常用剩余项（ramp / ferry / highway change / arrive 左右） | 8/9、15/16/17、51/52/53、24/25 |
| NAME_CHANGE | 5 FOLLOW_ROAD |

> 具体以 androidx Car App Library 实际枚举集合为准，实现时对照生成完整表并沉淀为代码生成脚本。

## 3. Step.lanes → 0x5204（LaneGuidanceInformation）

AA 侧为象征化车道（`Step.addLane(Lane)`，Lane = 方向 shape 集合 + suggested 高亮），
RGI 侧为逐车道角度向量。映射为有损但语义保真转换：

| AA LaneDirection shape | 角度值 |
|---|---|
| SHAPE_STRAIGHT | 0 |
| SHAPE_LEFT / SHAPE_NORMAL_LEFT | -90 |
| SHAPE_SLIGHT_LEFT | -45 |
| SHAPE_RIGHT / SHAPE_NORMAL_RIGHT | +90 |
| SHAPE_SLIGHT_RIGHT | +45 |
| SHAPE_SHARP_LEFT / SHAPE_SHARP_RIGHT | -135 / +135 |
| SHAPE_U_TURN_LEFT / SHAPE_U_TURN_RIGHT | ±180 |
| SHAPE_UNKNOWN | 省略该方向（车端哨兵 1000） |

- 车道 status：AA `Lane.isSuggested` → 2 推荐；否则 1 可行；不可行车道 AA 不下发（车端 status 0 不需要发送侧构造）。
- **上限 8 车道**（车端原生容量，超发即丢）。
- 一个车道含多方向（组合车道）→ 多角度进 angles[]，高亮角 = suggested 方向的角度。
- `lanesImage` 位图在 RGI 通路**不使用**（纯语义，车端自绘）。结构化车道是主力，这是本 App 相对 Google Maps 的数据优势。

## 4. 发送器状态机（伪代码）

```
状态: IDLE → SUBSCRIBED → GUIDING → (LOADING|REROUTING)* → ARRIVED → IDLE

on iAP2 Identify 含 0x5200/0x5203 sendmsgs 且组件 0x001E:
    记录容量参数(字符串上限/机动槽数/车道窗口), 等待
on 0x5200 StartRouteGuidanceUpdates:
    SUBSCRIBED; 若 AA 已在导航则立即注入当前快照
on AA navigationStarted(Trip):
    GUIDING
    发 0x5201(state=1, 全字段) 
    发 0x5202 窗口(当前机动起, ≤机动槽数, 索引全局递增)
    若当前机动带车道: 先发 0x5204 窗口(≤车道窗口), 再发激活它的 0x5201
on Trip 更新:
    内容变化才发: 0x5201(距离/道路/机动列表) / 0x5202(变更机动)
    车道索引移动 → 补发未发过的 0x5204
on 重算(NaviSession.recalculating / Trip loading):
    发 0x5201(state=3 或 5); 不清洗车道缓存; 挂起字段推送
on 到达:
    发 0x5201(state=2)
on AA navigationEnded:
    发 0x5201(state=0) → IDLE(保持 SUBSCRIBED)
on 0x5203 / 会话断开:
    IDLE; 清空发送缓存(已发索引记账)
```

已发索引记账：维持"车端持有"窗口模型（发过哪些机动/车道事件），镜像 iOS `CRAccNavController` 行为：索引前进不回收、路线 reset 才清空。

## 5. 节流与节奏

沿用 TripPusher 现行策略，无需新设计：内容变化才推 + 距离阶梯（>10km 公里级 / >1km 百米 / >200m 50m / 以下 10m），真车 60km/h 约 3 秒一条。RGI 消息量级数百字节，此节奏下带宽与 CPU 占用可忽略。

## 6. 数据源接入的三条路线

1. **正道：AA 宿主 Trip 通道**。盒子 AA 宿主解析 GAL 导航消息（DHU 二进制已证消息存在：`gal.NavigationLane` 等）。TripPusher 侧零改动。
2. **保底/先锋：手机旁路推送**。amapilot 为自有 App，可加一条手机→盒子的直推通道（WebSocket/本机通道）喂发送器。协议层完全不变。手机直连实验（Phase 1c）用的就是它。
3. **补充：高德车机版导航广播**（盒子本机导航模式）。盒子装有高德车机版，其导航状态广播接口（ aftermarket 车机 HUD/仪表生态的常规来源，置信中，字段格式与开放性待查高德车机版对接文档 + 实测盒子上的广播是否对外开放）可作为第三数据源，使本机导航模式下 HUD 同样有箭头。三路源喂同一个 RGI 发送器，各写一个 adapter。
   - 产品逻辑待定：手机导航与本机导航同时活跃时的源优先级（建议：最近活跃导航会话优先，或手机优先本机兜底）。

## 7. 验收对照

- 语义正确性：对拍 mib2q `rgd_tlv.c` 解析结果与 fixture（见 verification.md L0）
- 行为正确性：mock 车断言（0x5204 先于 0x5201、窗口不越界、截断生效、状态机全路径）
- 端到端：mock 车 HUD 窗口显示箭头/路名/距离/车道条
