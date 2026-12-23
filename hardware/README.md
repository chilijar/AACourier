# 硬件平台

当前支持的板型是 [Radxa Zero 3W](radxa-zero-3w/README.md)（RK3566）。板级文件按型号存放：

| 路径 | 内容 |
|---|---|
| [`radxa-zero-3w/`](radxa-zero-3w/) | 部署指南、部署脚本和测试、systemd、板载蓝牙恢复、DMC 调频、转码及台架工具 |
| [`cross-aarch64.sh`](cross-aarch64.sh) | 通用 Linux ARM64 交叉构建，供各板型使用 |
| [`requirements.md`](requirements.md) | 早期转接盒选型与硬件要求参考 |

后续若选用 Orange Pi，按确认的型号新增同级目录。编码能力以目标系统上的实际测试为准：验证
4K HEVC 解码、有效画幅裁剪后 H.264 硬编码，以及车机对输出码流的兼容性。AA、CarPlay 和 RGI
协议代码共用仓库根目录的 `crates/`。
