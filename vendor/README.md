# vendor/ — 第三方参照实现

本目录为逐字拷贝的第三方代码（**未做任何源码修改**，仅调整 Cargo.toml 的路径依赖），
作为 AACourier 的协议对拍参照。

| 目录 | 来源 | 许可证 |
|---|---|---|
| `carplayd-metadata/` | https://github.com/lvalen91/carplayd @ `4eb254499aa00f456aea91d00755cf150c7d18a4`，路径 `rust/carplayd/crates/metadata` | 公有领域（作者声明 clean-room） |
| `carplayd-iap2-core/` | 同上，路径 `rust/carplayd/crates/iap2-core` | 公有领域 |

**用途**：`crates/refcar`（参考车机）使用这两个 crate 的链路成帧、识别状态机、
Identify 构造、0x5200 订阅体与信件解析器对拍我们的实现。这些代码经作者与真机
（真 iPhone 有线会话）设备级验证——它们的解析器接受我们的信件，即我们的信件
与真机行为兼容。

上游版本演进时以同 commit 锚定更新，并重跑 `cargo test`（包含其自带测试）。
