# 硬件要求

## 结论

- **RGI（HUD 元数据）通路：硬件零增量。** 走已有 iAP2 控制会话，消息量级数百字节，不新增编解码、射频、接口；解析器 + 状态机 CPU 占用可忽略。
- 所有基线硬件需求都在已工作的主屏链路里，现有盒子 BOM 满足。
- 真正新增的"硬件要求"在车端（HUD 物理存在 + 车机固件原生消费 RGI），不在盒子端。

## 基线需求（主屏 AA→CarPlay 已隐含）

| 项 | 要求 | 用途 |
|---|---|---|
| 对车 USB | USB Device/gadget 模式，iAP2 + NCM 承载 | 对车扮演 iPhone；USB 2.0 HS 带宽足够（720p/1080p H.264 约 20-30 Mbps） |
| 对手机无线 | 5GHz WiFi（P2P/直连）+ BLE | AA 无线发现、配对、数据面 |
| 视频编码 | H.264 硬件编码器，主屏分辨率（1280×720@60 起，视车型声明） | CarPlay 主屏视频流 |
| 视频解码 | H.264 硬件解码器 | 接收手机 AA 视频 |
| 音频 | AAC 编码（对车）+ AA 侧解码（Opus/PCM）+ 麦克风上行 | 音频双向 |
| SoC/RAM/Flash | full Android + AA 宿主 + CarPlay 栈；典型 2GB RAM、8-16GB eMMC | 已满足 |
| 供电 | 车 USB 5V 功耗预算（WiFi + SoC 峰值）；熄电重启策略 | 盒子类通用问题 |

## MFi：不需要

盒子对车扮演 iPhone（手机侧）。MFi 认证是车机（配件侧）向手机证明自己，盒子只管接收验证结果。
catplay 声称需要 MFi 芯片是因为其用法是"收真 iPhone 的无线 CarPlay"（配件角色），与本项目架构方向相反。

## RGI 通路增量

无。唯一关联：若对车走无线 CarPlay，RGI 理论照常但需实测（见风险清单）。

## altScreen 通路预留（延后项）

将来做仪表视频（stream 111）时的增量：

- 第二路 H.264 编码通道（约 600p30 重编码）+ 第二路解码通道
- SoC VENC/VDEC 多通道并发吞吐核实（多数中端 SoC 支持多通道但有总吞吐上限）
- RAM 增加帧缓冲（每路 1080p NV12 双缓冲约 6MB 级）

选型/审计时预留，当前不是约束。

## 车端条件（采购/测试视角的"硬件配置差异"）

1. HUD 物理存在（车没配 HUD 即无投射目标）
2. 车机固件原生消费 RGI（Identify 声明 + 发 0x5200 + 渲染三件套）→ 真 iPhone 判据测试回答

## 黑盒盒子硬件审计清单（adb 可做）

```
getprop ro.board.platform ro.hardware ro.product.cpu.abilist   # SoC/ABI
cat /proc/cpuinfo /proc/meminfo                                  # CPU/RAM
cat /proc/version                                                # 内核
ls /configfs/usb_gadget/ 或 ls /sys/class/usb_gadget            # gadget 支持
getenforce                                                       # SELinux
```

去查 SoC 规格书里 VENC/VDEC 通道数与总吞吐，决定 altScreen 余量。
