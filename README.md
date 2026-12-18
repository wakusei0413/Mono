<p align="center">
  <img src="apps/mono-desktop/assets/mono.png" width="96" alt=""><br>
  <img src="docs/wordmark.svg" width="180" height="68" alt="Mono 单声道">
</p>

<p align="center">
  <a href="https://github.com/wakusei0413/Mono/releases"><img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-0078D4"></a>
  <a href="Cargo.toml"><img alt="Rust 2024 Edition" src="https://img.shields.io/badge/Rust-2024-444444"></a>
  <a href="LICENSE"><img alt="Mozilla Public License 2.0" src="https://img.shields.io/badge/License-MPL--2.0-28785C"></a>
</p>

<p align="center">
  <a href="https://github.com/wakusei0413/Mono/releases"><strong>下载与更新日志</strong></a> ·
  <a href="docs/DEVELOPMENT.md">开发指南</a> ·
  <a href="https://github.com/wakusei0413/Mono/issues">问题反馈</a>
</p>

## 下载安装

在 [Releases](https://github.com/wakusei0413/Mono/releases) 中选择版本，展开 **Assets** 下载对应文件。

| 平台 | 版本 | 文件 | 启动方式 |
| --- | --- | --- | --- |
| Windows x64 | 安装版 | `*-Setup.exe` | 运行安装程序 |
| Windows x64 | 便携版 | `*-Portable.zip` | 完整解压后运行 `mono.exe` |

两个版本均包含桌面播放器、命令行工具 `mono-cli.exe` 和 FFmpeg。

## 开发与反馈

- [从源码构建](docs/DEVELOPMENT.md) · [桌面端](apps/mono-desktop) · [命令行工具](apps/mono-cli) · [核心组件](crates)
- [插件授权](COPYRIGHT.md#插件)
- [提交问题](https://github.com/wakusei0413/Mono/issues/new)时，请附上版本号、操作系统和复现步骤。请移除日志中的账号信息和登录凭据。

## 许可与版权

Copyright © 2026 wakusei0413 and Mono contributors.

Mono 源代码采用 [Mozilla Public License 2.0](LICENSE)。独立插件可自行选择开源或专有许可。

[版权与品牌使用](COPYRIGHT.md) · [第三方声明](THIRD_PARTY_NOTICES.md)
