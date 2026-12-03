# vendor/ — 第三方参照实现

本目录为第三方代码的拷贝（**未做源码修改**，仅做了构建结构适配），作为 AACourier 的
协议实现基座与对拍参照。

| 目录 | 来源 | 许可证 | 适配 |
|---|---|---|---|
| `catplay/` | https://github.com/catplay-labs/catplay @ `4eb254499aa00f456aea91d00755cf150c7d18a4` 同源快照（2026-12-03 clone） | **无 LICENSE 文件**（决策见下） | 删除其 workspace 根 Cargo.toml，使各 crate 可作为独立路径依赖引入；其余零改动 |
| `carplayd-metadata/` | https://github.com/lvalen91/carplayd @ `4eb254499aa00f456aea91d00755cf150c7d18a4`，路径 `rust/carplayd/crates/metadata` | 公有领域（作者声明 clean-room） | 仅修 iap2-core 的路径依赖 |
| `carplayd-iap2-core/` | 同上，路径 `rust/carplayd/crates/iap2-core` | 公有领域 | 同上 |

**catplay 许可证决策（2026-12-03）**：上游无 LICENSE 文件，法律上默认保留所有权利；
本项目决策为"不与任何方签署协议、仓库完整开源（整仓 GPL-3.0）、按开源使用"，
残余模糊性已知悉并存档（见 docs/references.md）。catplay 的用途：
- `carplay/catplay_carplay`（AirPlay RTSP 会话/流/控制信道/FairPlay/HAP 配对）——W3/W4 的引入基座
- `bluetooth/catplay_bt`（经典蓝牙 iAP2/RFCOMM）——W1 参照
- 其余 core/async crates 为上述的依赖树

**用途分层**：`crates/refcar` 用 carplayd crates 做有线会话对拍；`crates/airplay`
（W3 集成层）以 catplay_carplay 为基座构建 AirPlay 客户端（手机角色）。
上游版本演进时以 commit 锚定更新，并重跑 `cargo test`（包含其自带测试）。
