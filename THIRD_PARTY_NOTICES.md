# Mono · 第三方声明

各组件保留原作者的版权及许可条款。

| 组件 | 来源与许可 |
| --- | --- |
| gpui-pre-windows | Mono 在上游 Windows 后端基础上修改了 Windows 7 兼容逻辑，见 [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0) 和仓库内的 `compat/win7/gpui-pre-windows/LICENSE-APACHE`。 |
| YY-Thunks | [Chuyu-Team/YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks)，MIT，提供 Windows 兼容支持。随包附带 `LICENSE-YY-THUNKS`（仓库内路径为 `compat/win7/LICENSE-YY-THUNKS`）。 |
| FFmpeg | [FFmpeg](https://ffmpeg.org/legal.html) 提供 ffmpeg 和 ffprobe。具体许可以该版本的构建配置和随附许可为准。对应源码见同一版本 [Releases](https://github.com/wakusei0413/Mono/releases) 中的 `ffmpeg-*-source.tar.gz`。 |
| 平台图标 | Simple Icons 13.21.0（[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/)）及 Arcticons 的 QQ 音乐图标（已加粗描边，沿用 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)）。已记录的来源见随包的 `BRAND_ICONS.md` 或仓库中的 `apps/mono-desktop/assets/brands/README.md`。 |
| AM-Light | 歌词弹簧动效、逐字扫光/双层泛光、景深高斯模糊与边缘渐隐算法移植自 [N20xDuli/AM-Light](https://github.com/N20xDuli/AM-Light)，MIT License，Copyright (c) 2026 N20xDuli（Mono 中统一以 `cosmic-text` + `wgpu` WGSL 跨平台实现）。 |

平台标识仅用于标明内容来源。各平台名称及商标归其权利人所有。

Rust 依赖的具体版本记录在源码中的 `Cargo.lock`。本页未逐项列出全部传递依赖。
