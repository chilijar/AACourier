# wifi-probe 实测结果：WifiNetworkSpecifier 弹窗行为

> 实测环境：模拟器 amapilot_test（AOSP，API 34，headless），2026-12-03。
> 测试方法：无 Gradle 纯 SDK 工具链构建的最小探测 App（本目录），显式广播精确触发第 N 次
> `requestNetwork`，uiautomator dump 检测弹窗，logcat 记录回调。脚本化可复现。

## 结论一览

| # | 场景 | 结果 |
|---|---|---|
| 1 | 前台 App 发起 specifier 请求 | 系统弹确认框："Connect to device / WiFi Probe app wants to use a temporary Wi-Fi network to connect to your device / AndroidWifi / Cancel / Connect" |
| 2 | **后台 App 发起请求** | **静默拒绝**（~12ms 即 onUnavailable，无弹窗）——请求必须来自前台上下文 |
| 3 | 已批准且请求仍存活时，同进程再发请求 | **无新弹窗**，网络直接 onAvailable（批准态绑定存活的请求） |
| 4 | 进程重启后再发请求 | **弹窗重现**（批准不跨进程持久） |
| 5 | WiFi 射频关→开（svc wifi disable/enable） | onLost 后**不自动重连**；再发请求 → **弹窗重现** |
| 6 | 重复请求互相顶替 | 出现噪音弹窗"Something came up. The application has cancelled the request to choose a device"（探测脚本固有，真实 App 持单一请求不会遇到） |

**核心判定：specifier 的用户批准绑定的是"请求生命周期"——请求死亡（进程重启、网络丢失后重发）就需要重新批准。**

## 对架构设计的影响

1. **风险 5b 证实为真**：specifier-only 的 UX 是"每趟车（每次请求重建）点一次 Connect"。功能成立、链路闭合，但不是无感。
2. **设计策略修正**：
   - 持有请求不轻易释放（前台服务常持），依赖框架在网络重现时重匹配（此行为模拟器无法测——虚拟 AP 不会消失，留给真车验证）
   - 连接丢失后重发请求是兜底路径，代价是弹一次窗
   - 请求必须从前台上下文发起（FGS 预计满足，真机验证；后台态秒拒是硬规则）
3. **首选缓解通道：WifiNetworkSuggestion**——一次性通知式批准、跨重启持久、系统自动加入。这是为该场景设计的官方通道， specifier 弹窗问题天然绕开。模拟器无法真实测试（单一固定虚拟网络），列入真机实测项。
4. 开发期兜底：Settings 手动连一次。
5. 量产后彻底方案：盒子形态（系统级 WiFi 控制，无此约束）。

## 真机阶段待测清单（从本次模拟器测试外推）

- [ ] Suggestion 通道：加入建议 → 一次性批准 → 系统自动加入车机网络（含无互联网网络的行为）→ 跨重启持久性
- [ ] 前台服务（FGS）发起 specifier 请求是否满足"前台"要求
- [ ] 真实"离车/回车"（网络消失/重现、射频常开）时持有请求是否静默重匹配
- [ ] 国产 ROM 的弹窗/批准记忆行为差异（本次为 AOSP 基线）

## 复现

```bash
./build.sh                                   # 构建探测 APK
adb install -r build/wifi-probe.apk
adb shell pm grant dev.aacourier.wifiprobe android.permission.ACCESS_FINE_LOCATION
adb shell am start -n dev.aacourier.wifiprobe/.Main
adb shell am broadcast -a dev.aacourier.wifiprobe.REQUEST -n dev.aacourier.wifiprobe/.ProbeReceiver
adb logcat -s WiFiProbe                      # 观察回调
adb shell uiautomator dump /sdcard/wd.xml && adb pull /sdcard/wd.xml  # 检测弹窗
```
