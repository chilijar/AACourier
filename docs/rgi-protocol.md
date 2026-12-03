# RGI（Route Guidance Information）协议契约

> 盒子作为"iPhone 角色"向车机发送导航元数据的完整规格。
> Ground truth 来源：`luka-dev/mib2q-carplay-rgi` 项目对 iOS 26.6 (23G71) accessoryd / CarPlay.framework 的反编译，
> 及 `hook/routeguidance/rgd_tlv.h` 的实现级 TLV 定义（MHI3 libesoiap2.so 类型信息交叉验证）。
> 本文档为其提炼 + 本项目视角重组，字段证据以原仓库 docs 为准。

## 1. 消息族（iAP2 层）

| Msg | 名称 | 方向 | 用途 |
|---|---|---|---|
| 0x5200 | StartRouteGuidanceUpdates | 车机 → 手机 | 订阅请求 |
| 0x5201 | RouteGuidanceUpdate | 手机 → 车机 | 路线级状态与汇总 |
| 0x5202 | RouteGuidanceManeuverUpdate | 手机 → 车机 | 逐机动描述 |
| 0x5203 | StopRouteGuidanceUpdates | 车机 → 手机 | 停止订阅 |
| 0x5204 | RouteGuidanceLaneGuidanceInformation | 手机 → 车机 | 车道事件 |

### 1.1 能力协商前提（车机侧声明，手机无法伪造）

1. iAP2 Identify（IdentificationInformation）中声明消息收发能力：
   `sendmsgs = 0x5200, 0x5203`；`recvmsgs = 0x5201, 0x5202, 0x5204`
   （ftojke `iap2_ident.cfgfrag` 即此格式，驱动原生将其编进 IdentificationInformation）
2. Identify 组件 **0x001E RouteGuidanceDisplayComponent**（即 IdentificationInformation 的 param 30，carplayd 实现中其组件 id 为 42，与 mib2q 的 TLV 0x001E 交叉吻合），内含 9 个容量参数（发送端硬约束）：

| 内层 TLV | 参数 |
|---|---|
| 0x0000 | componentId |
| 0x0001 | name |
| 0x0002 | maxCurrentRoadNameLength |
| 0x0003 | maxDestinationNameLength |
| 0x0004 | maxAfterManeuverRoadNameLength |
| 0x0005 | maxManeuverDescriptionLength |
| 0x0006 | maxGuidanceManeuverStorageCapacity（机动缓存槽数，Audi 实例 32） |
| 0x0007 | maxLaneGuidanceDescriptionLength |
| 0x0008 | maxLaneGuidanceStorageCapacity（车道事件窗口，Audi 实例 6） |

**字符串必须按声明长度截断；机动列表/车道事件只能发声明容量内的窗口。**

### 1.2 订阅握手（0x5200）

车机发 Start，字段：`0x0000 componentId`、`0x0001 sourceName`、`0x0002 sourceSupportsRG`、`0x0003 supportsExitInfo`。
手机收到后开始推送 0x5201/0x5202/0x5204，直至收到 0x5203 或会话结束。

## 2. RouteGuidanceUpdate（0x5201）字段表

| TLV | 字段 | 类型/语义 | 备注 |
|---|---|---|---|
| 0x00 | componentId | u16 | |
| 0x01 | RouteGuidanceState | 见 §2.1 七态 | |
| 0x02 | ManeuverState | 机动状态 | |
| 0x03 | CurrentRoadName | string | 按容量截断 |
| 0x04 | DestinationName | string | |
| 0x05 | EstimatedTimeOfArrival | 秒 | |
| 0x06 | TimeRemainingToDestination | 秒 | |
| 0x07 | DistanceRemaining | 米 | |
| 0x08/0x09 | DistanceRemaining DisplayString/Units | 忽略 | 车端按本地格式化（mib2q 有意不解析） |
| 0x0A | DistanceRemainingToNextManeuver | 米 | HUD 距离倒数的主源 |
| 0x0B/0x0C | DistToNextManeuver DisplayString/Units | 忽略 | 同上 |
| 0x0D | ManeuverCurrentList | 索引数组 | slot 化后列表，`[0]` 为当前机动 |
| 0x0E | ManeuverCount | u16 | |
| 0x0F | RouteGuidanceBeingShownInApp | bool | **语义是"导航 UI 在前台"而非"路线活跃"**；第三方 App/后台恒 0 |
| 0x10/0x11/0x12 | LaneGuidance CurrentIndex/TotalCount/Showing | | 激活哪个车道事件 |
| 0x13 | SourceName | string | 本地化 App 显示名（非 bundle ID） |
| 0x14 | SourceSupportsRouteGuidance | bool | 元数据开关；Waze 发 0 即整体停用 |
| 0x15 | DestinationTimeZoneOffsetMinutes | 可选 | 跨时区 ETA 边角 |
| 0x16 | StopType | 可选 | |
| 0x17 | ChargingStationInfoList (EV) | 可选 | |
| 0x18-0x1A | Arrival/Departure/FinalWaypoint BatteryLevel | 可选 | EV 字段，当前忽略 |

### 2.1 RouteGuidanceState 七态

| 值 | 状态 |
|---|---|
| 0 | NO_ROUTE_SET |
| 1 | ROUTE_SET |
| 2 | ARRIVED |
| 3 | LOADING |
| 4 | LOCATING |
| 5 | REROUTING |
| 6 | PROCEED_TO_ROUTE |

## 3. RouteGuidanceManeuverUpdate（0x5202）字段表

| TLV | 字段 | 语义 |
|---|---|---|
| 0x00 | componentId | |
| 0x01 | Index | 机动索引，**持续增长不回收**，车端 LRU 槽位缓存（≤32） |
| 0x02 | ManeuverDescription | 指令文本 |
| 0x03 | ManeuverType | 0..53，255 = NOT_SET（见 §3.1） |
| 0x04 | AfterManeuverRoadName | 机动后路名 |
| 0x05/06/07 | DistanceBetweenManeuver (+Display/Units) | 机动间距离；**可发 -1/缺省**（Google Maps 同款，车端兜底） |
| 0x08 | DrivingSide | 行驶侧 |
| 0x09 | JunctionType | iOS 只发 0（交叉口）/1（环岛） |
| 0x0A | JunctionElementAngle | 路口元素角度（可省略） |
| 0x0B | JunctionElementExitAngle | 出口角（可省略） |
| 0x0C | LinkedLaneGuidanceInfo | 关联车道事件索引 |
| 0x0D | ExitInfo | 高速出口信息 |

### 3.1 机动类型枚举（0..53）

**线上行为补充（carplayd 设备实测，公有领域来源）**：路线起点（及重算时）0x5202 是**突发流**——iOS 连发约 6 条消息描述**不同的**后续机动步骤，而非对单值的增量更新；接收端典型汇聚策略为"5 秒窗口内距离最小者即当前机动"。发送端照此复刻：把机动窗口作为一串独立 0x5202 发出，不假设接收端按序合并。

```
0 NO_TURN            1 LEFT_TURN          2 RIGHT_TURN         3 STRAIGHT_AHEAD
4 U_TURN             5 FOLLOW_ROAD        6 ENTER_ROUNDABOUT   7 EXIT_ROUNDABOUT
8 OFF_RAMP           9 ON_RAMP            10 ARRIVE_END_OF_NAVIGATION
11 START_ROUTE       12 ARRIVE_AT_DESTINATION
13 KEEP_LEFT         14 KEEP_RIGHT        15 ENTER_FERRY       16 EXIT_FERRY
17 CHANGE_FERRY      18 START_ROUTE_WITH_U_TURN           19 U_TURN_AT_ROUNDABOUT
20 LEFT_TURN_AT_END  21 RIGHT_TURN_AT_END
22 HWY_OFF_RAMP_LEFT 23 HWY_OFF_RAMP_RIGHT
24 ARRIVE_DESTINATION_LEFT   25 ARRIVE_DESTINATION_RIGHT
26 U_TURN_WHEN_POSSIBLE      27 ARRIVE_*（归 ARRIVE 组）
28..46 ROUNDABOUT_EXIT_1..19
47 SHARP_LEFT        48 SHARP_RIGHT       49 SLIGHT_LEFT       50 SLIGHT_RIGHT
51 CHANGE_HIGHWAY    52 CHANGE_HIGHWAY_LEFT   53 CHANGE_HIGHWAY_RIGHT
255 NOT_SET
```

## 4. RouteGuidanceLaneGuidanceInformation（0x5204）车道模型

**车道是独立事件序列，与机动索引无关。** 车道可以在一个机动内到达、消失、再现、切换。

| TLV | 字段 |
|---|---|
| 0x00 | componentId |
| 0x01 | LaneGuidanceIndex（车道事件自身索引序列） |
| 0x02 | LaneInformations：逐车道 status（0 不可行 / 1 可行 / 2 推荐）、angles（每车道最多 16 个角度值）、高亮角、车道位 |
| 0x03 | LaneGuidanceDescription（如 "使用左侧 2 车道"） |

原生存储：8 车道 × 16 角度。

### 4.1 发送侧时序规则（违反会被车端丢弃）

1. **0x5204 必须先于激活它的 0x5201 发出**（iOS 的顺序：机动 → 车道 → 路线更新）。
2. 发"窗口"：从当前车道索引起、只发未发过的、不超过 `maxLaneGuidanceStorageCapacity` 的事件；`currentLaneGuidanceIndex` 移动时重发未持有部分。
3. 0x5201 携带当前车道索引时，车端会丢弃低于该索引的事件（发送端无需主动回收）。
4. 重算不清洗车道缓存；路线重置（reset 语义）会清洗。
5. 无 LaneGuidanceIndex 的 0x5204 被丢弃。

## 5. 状态机与生命周期

```
car 0x5200 ──> [订阅激活]
AA navigationStarted ──> 0x5201(state=1 ROUTE_SET) + 机动窗口 0x5202 + 车道窗口 0x5204(如有)
Trip 更新 ──> 增量 0x5201（距离/道路/索引）与 0x5202（变更机动）
重算中   ──> 0x5201(state=3 LOADING / 5 REROUTING)
到达     ──> 0x5201(state=2 ARRIVED)
导航结束 ──> 0x5201(state=0 NO_ROUTE_SET)
car 0x5203 ──> [订阅停止]
```

节奏参考：真 iPhone 按内容变化推送；本项目沿用 TripPusher 的"内容变化才推"（距离阶梯：>10km 按公里 / >1km 百米 / >200m 50m / 以下 10m；真车 60km/h 约 3s 一次）。

## 6. 车端已知容忍边界（= 发送端合法行为空间）

| 来源 App | 已知偏差 | 车端兜底行为 |
|---|---|---|
| Google Maps | DistanceBetweenManeuver = -1/缺失 | 距离条用步长上限（15% 阈值） |
| 高德 iOS | junctionType 恒 0（环岛也发 0）、无角度 | 环岛语义由车端补偿栈纠正（CP28/29/30 → 环岛左/出/右） |
| Apple | 车道高亮角有时在 angles[] 内有时缺席 | 缺高亮取首角；缺方向 → 1000 哨兵值 |
| Waze | sourceSupportsRG = 0 | 整条 RGI 链路静默停用 |

角度语义：超 ±180 视为未知（车端 HUD 转 0xFF）。

## 7. 无线承载（待验证项）

mib2q 全部实证来自 USB 有线。RGI 为 iAP2 会话层消息，理论上与承载无关（无线 CarPlay 会话内同样流转），但**无公开无线实证**。开发期用 mock 车无线形态持续验证，实车阶段复核。

## 8. 真实 iPhone 侧字段来源（复刻行为参考）

iOS 侧链路（反编译结论，THIRD_PARTY_NAV_APPS.md）：

```
CPMapTemplate.startNavigationSessionForTrip
  → delegate mapTemplateShouldProvideNavigationMetadata（App 侧唯一开关，不实现即发 0）
  → CPNavigationSession.setSendsNavigationMetadata
  → CPRouteGuidance(22 参数)/CPManeuver(13 参数) 序列化
  → accessoryd → iAP2
```

**元数据不含任何图片**（symbolImage/junctionImage 等均为 CarPlay 屏幕专用属性，不上 iAP2）。
车端拿到语义（类型、路口形状、角度、距离、字符串）自己画图标。

CPManeuver 13 参数：componentID, index, instructionVariants, maneuverType, roadFollowingManeuverVariants, initialDistance, initialDistanceDisplay, trafficSide, junctionType, junctionElementAngles, junctionExitAngle, linkedLaneGuidanceIndex, highwayExitLabel。
CPRouteGuidance 22 参数：与 §2 字段一一对应（含 EV 三参数）。

## 9. 本项目发送端最小合法集（首联调目标）

state=1 + CurrentRoadName + DestinationName + ETA + DistanceRemaining + DistanceToNextManeuver + 当前机动 0x5202（Index/Type/Description） + sourceSupportsRG=1。
先亮 HUD 再逐步加：车道、机动列表窗口、ETA/剩余时间、行驶侧、后接路名。
