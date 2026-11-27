# Mono（单声道）项目规划书

> **愿景**：多平台聚合，归于一处纯粹听感。  
> 打造一款**极致低内存、Apple Music 级丝滑交互、全端共享 Rust 核心**的跨平台音乐客户端——统一聚合网易云音乐、QQ 音乐、Spotify、Apple Music 等平台，并通过统一主账号实现零知识云同步与跨设备无缝听歌体验。

---

## 一、产品定位与核心体验红线

### 1.1 解决的核心痛点
- **官方客户端臃肿**：动辄占用 500MB~1GB+ 内存，启动慢、广告杂、后台耗资源。
- **第三方客户端仍卡顿**：多基于 Electron 或未经桌面优化的跨端壳，存在**滚动掉帧、点击慢半拍、甚至需按两遍才响应**的问题。
- **多平台割裂**：听歌要在网易云、QQ 音乐、Spotify、Apple Music 间来回切换，换设备还要重复扫码登录。

### 1.2 不可妥协的体验指标（Non-Negotiables）
| 维度 | 目标标准 |
| :--- | :--- |
| **桌面内存占用** | 常态运行控制在 **50~120MB** 级（拒绝引入 Electron / WebView2） |
| **鼠标平滑滚动** | Windows / macOS 均实现 60/120/144Hz VSync 物理平滑滚动，绝不生硬跳格、绝不吞点击与焦点 |
| **点击响应延迟** | 所有高频交互（切歌、收藏、切页）**当帧（< 8ms）乐观反馈**，杜绝「慢半拍 / 点两遍」 |
| **视觉与动效** | 对标 macOS Apple Music：流光动态背景、自然弹簧曲线、平滑逐字歌词、统一极简美学 |
| **多端统一体验** | 桌面（Windows / macOS）+ 手机（Android，兼顾 iOS）共享核心能力与同一主账号云同步 |

---

## 二、总体技术架构

核心策略：**纯 Rust 共享核心（100% 跨平台复用） + 桌面/移动端各自选用最优单引擎 UI**。

> **架构铁律**：桌面端坚持**单一渲染引擎（纯 GPUI）**，不与 Tauri/WebView 混搭，从根本上避免 WebView2 常驻内存回涨、双事件循环抢焦点以及子窗口遮挡（Airspace）问题。

```text
┌──────────────────────────────────┐   ┌──────────────────────────────────────────┐
│  桌面端 UI：mono-desktop          │   │  移动端 UI：mono-mobile                   │
│  · 技术栈：纯 GPUI (Rust)         │   │  · 首选：React Native (新架构 Fabric+JSI) │
│  · 极致几十 MB 内存 + 原生 GPU    │   │    + Reanimated (UI线程120Hz) + FlashList │
│  · VSync 物理平滑鼠标滚轮         │   │    + react-native-skia (流光Shader)       │
│  · theme.toml 样式/动效热加载     │   │  · 备选：Kotlin Jetpack Compose (Android) │
└────────────────┬─────────────────┘   └────────────────────┬─────────────────────┘
                 │ Cargo 直接依赖                            │ Mozilla UniFFI (自动生成绑定)
                 └────────────────────┬─────────────────────┘
                                      ▼
┌─────────────────────────────────────────────────────────────────────────────────┐
│                       核心共享层：mono-core（纯 Rust）                            │
│  · Local-First SQLite 本地数据库（歌单、曲目缓存、历史、设置）                      │
│  · 统一领域模型（Track / Album / Playlist / Lyrics / HomeSection）                │
│  · 播放队列状态机 & 音频解码引擎（Symphonia / Rodio 等）+ 封面后台降采样管线        │
│  · 端到端加密保险库（Argon2id + XChaCha20-Poly1305）& 增量云同步客户端             │
└─────────────────────────────────────┬───────────────────────────────────────────┘
                                      │ 统一抽象：MusicProvider & AudioBackend
          ┌───────────────────────────┼────────────────────────────┐
          ▼                           ▼                            ▼
┌───────────────────┐       ┌───────────────────┐       ┌─────────────────────────┐
│ Phase 1：网易云    │       │ Phase 4：多平台    │       │  云同步服务：mono-sync   │
│ NetEaseProvider   │       │ QQ / Spotify / AM │       │  · Rust Axum / CF Worker│
│ (后期支持热更插件) │       │ + 本地无损/WebDAV │       │  · 仅存加密密文与同步状态│
└───────────────────┘       └───────────────────┘       └─────────────────────────┘
```

---

## 三、无痛开发工程体系（解决 GPUI 编译与预览痛点）

GPUI 最大的短板是**缺乏原生热重载**与**首次冷编译慢**。立项第一天即需配齐以下 4 项基建，将日常改 UI 的反馈周期压缩到可接受范围：

### 3.1 锁定工具链与极速增量编译配置
1. **固定 Rust 版本**：项目根目录放置 `rust-toolchain.toml`，锁定与 `gpui` 兼容的稳定版本；`Cargo.toml` 锁定稳定的 `gpui` commit，避免跟进激进 fork 频繁触发全量重编。
2. **Windows 替换快速链接器（必做）**：在 `.cargo/config.toml` 中将默认 MSVC `link.exe` 切换为 **`lld-link`**，可将增量链接耗时从十余秒降至 **2~4 秒**。
3. **针对 16GB 内存机器的 Dev Profile 调优**：
   ```toml
   [profile.dev]
   opt-level = 0
   debug = "line-tables-only" # 或 0，大幅降低链接内存与磁盘占用
   incremental = true

   # 仅对文字排版/渲染与音频解码等重依赖开启优化，保证开发期界面也丝滑
   [profile.dev.package."*"]
   opt-level = 2
   debug = 0
   ```
   > 内存紧张时在 `.cargo/config.toml` 的 `[build]` 中合理配置 `jobs`（例如 4~6），防止满核编译 OOM。

### 3.2 `theme.toml` 零编译热加载（解决 70% 视觉微调痛点）
- 将颜色、毛玻璃透明度、圆角、内边距、字号、**鼠标滚轮惯性摩擦系数、弹簧刚度/阻尼参数**全部抽离到外部 `theme.toml`。
- GPUI 启动后台文件监听（`notify` crate），保存文件即刻触发重绘——**调整视觉与滚轮手感实现 0 编译毫秒级预览**。

### 3.3 高效开发流辅助
- **`cargo-watch` + 页面状态记忆**：开发模式保存代码自动重编重启，并自动恢复上次退出时的页面与滚动位置（如直接停在歌词页/歌单页），无需反复点击进入。
- **独立组件预览入口（Mini Storybook）**：单独提供 `mono-preview` binary，只加载当前正在雕琢的单个组件（如平滑滚动列表或流光歌词页），跳过网络与音频初始化，实现秒级迭代。

---

## 四、核心技术模块设计

### 4.1 极致流畅的 4 条底层铁律
1. **自研 VSync 物理平滑鼠标滚轮（核心竞争力）**
   - 拦截 Windows 离散滚轮脉冲（每次 120 delta），不直接跳变偏移量，而是累加至目标位移/初速度；
   - 绑定显示器刷新率（VSync 60/120/144Hz）每帧用 **弹簧阻尼 / 指数衰减模型** 平滑推进滚动位置；
   - **严格保持点击与焦点穿透**：滚动插值绝不拦截鼠标点击和悬停命中测试（Hit-Test），根除「点两下才响应」。
2. **100% 乐观更新（Optimistic UI）**
   - 点击播放、切歌、喜欢、切歌单，**当帧（< 8ms）立刻更新 UI 选中态与播放动效**；
   - 网络请求、音频流拉取与缓存全在 Rust 后台异步线程池执行，失败后再优雅回滚提示。
3. **封面图异步降采样管线**
   - 严禁在 UI 渲染线程解码高分辨率原图；
   - 后台线程按显示尺寸（如列表 `96×96`、卡片 `320×320`）提前缩放到位，结合内存 LRU + 磁盘缓存直接上传 GPU 纹理，保障千首歌单滚动 0 掉帧。
4. **轻量 GPU Shader 流光背景**
   - 避免大面积每帧实时高斯模糊（极吃显卡）；
   - 将极小缩略图（如 `32×32`）喂给自定义 **Fragment Shader** 做慢速流体混合，GPU 占用极低且丝滑度对标 Apple Music。

### 4.2 数据驱动主页（解决「主页常态更新」需求）
无需塞入 WebView，采用与 Apple Music / Spotify 相同的 **Server-Driven UI（原生积木模式）**：
- UI 层预置 6~8 种高颜值原生积木：`HeroBanner`、`HorizontalCardRow`、`TrackGrid`、`ChartList`、`ArtistRow`、`QuickResume`；
- 各音源 Provider（网易云、QQ 音乐、Spotify 等）统一输出 `Vec<HomeSection>` 结构化数据；
- **效果**：多平台主页视觉完全统一、支持封面共享元素无缝过渡动画，且调整栏目/适配平台活动只需更新数据或插件脚本，无需重编 App。

### 4.3 多音源聚合与插件化架构
- **元数据与播放解耦**：
  - `MusicProvider` Trait：负责登录、首页 `HomeSection`、歌单、搜索、歌词（逐行/逐字 YRC）、音轨详情；
  - `AudioBackend` Trait：负责真实音频流播放——网易云、QQ 音乐、本地无损 FLAC 走 **Rust 统一音频引擎**；未来接入 Spotify（`librespot`/SDK）或 Apple Music（MusicKit / FairPlay DRM）时可无缝挂载各自合规播放后端。
- **跨平台聚合能力**：
  - 统一曲目标识 `TrackKey { provider, id }` 与跨平台指纹（歌名 + 艺人 + 时长），支持**多平台歌单混合收藏**与**灰歌自动跨平台匹配替补音源**。
- **音源热更新演进**：
  - Phase 1 先用纯 Rust 内置 `NetEaseProvider` 快速跑通；
  - 后期在 `mono-core` 中嵌入轻量脚本运行时（如 `QuickJS` 或 `Wasmtime`），把易受风控变动影响的接口解析层抽成几十 KB 的可热更新插件，接口失效时在线更新插件即可，免发新版客户端。

### 4.4 统一账号与零知识云同步（Mono Account）
实现「**新设备登录一次 Mono 账号，自动恢复全部歌单、设置、进度与已绑定的音乐平台登录态**」：

1. **端到端加密凭据保险库（Zero-Knowledge Vault）**
   - 用户设置主密码（或独立同步密钥）；
   - `mono-core` 在**本地**通过 `Argon2id` 派生主密钥，用 `XChaCha20-Poly1305` 将各平台 Cookie / OAuth Refresh Token 加密打包为密文 Blob；
   - 云服务器仅存储密文 Blob，**服务端零明文、无法解密**；新设备拉取后在本地解密即恢复多平台登录态。
2. **风控与稳定性红线**
   - **严禁云服务器代发音乐平台 API 请求**：所有音乐请求由用户设备本地直连，彻底规避机房 IP 封禁与账号风控；
   - **单平台登录态隔离**：QQ 音乐等 Cookie 有效期较短，需实现独立的静默刷新与过期降级——单一平台失效仅轻提示重新授权，不影响其他平台和主账号使用。
3. **Local-First 增量同步与接力播放**
   - 客户端所有操作优先读写本地 SQLite，断网可用、0 延迟启动；
   - 极简云服务（Rust `Axum` 或 `Cloudflare Workers + D1`）仅需 4 组接口：主账号鉴权、加密保险库读写、歌单/收藏/设置增量同步、可选 WebSocket 跨设备播放进度接力；
   - 同步层做成抽象 Trait，未来可轻松扩展 **WebDAV / S3 自托管同步**。

---

## 五、推荐仓库目录结构（Monorepo）

```text
mono/
├── rust-toolchain.toml          # 锁定 Rust 工具链版本
├── .cargo/
│   └── config.toml              # lld-link、编译优化与并发控制配置
├── Cargo.toml                   # Rust Workspace 根配置
├── crates/
│   ├── mono-core/               # 共享核心：模型、SQLite、同步、加密保险库、队列状态机
│   ├── mono-audio/              # 跨平台音频解码与播放抽象层
│   ├── mono-provider-netease/   # 网易云音乐 Provider（Phase 1）
│   ├── mono-ffi/                # Mozilla UniFFI 桥接层（导出给移动端）
│   └── mono-sync-server/        # 极简云同步后端（Rust Axum，与 core 共享数据结构）
├── apps/
│   ├── mono-desktop/            # 桌面端纯 GPUI 客户端 + theme.toml 热加载
│   │   ├── src/
│   │   ├── examples/preview.rs  # 单组件极速预览入口
│   │   └── theme.toml           # 视觉与物理滚动实时调参文件
│   └── mono-mobile/             # 移动端（React Native 新架构 / 或 Kotlin Compose）
└── docs/                        # 协议文档与设计规范
```

---

## 六、分阶段实施路线图（防烂尾计划）

### Phase 0：桌面手感与开发流验证原型（1~2 天）⭐ 关键决策点
- **目标**：不写任何业务代码，先验证 GPUI 方案能否达到预期手感与开发舒适度。
- **交付物**：
  1. 跑通 `mono-desktop` + `lld-link` + Dev profile，实测改一行 UI 代码的增量编译耗时；
  2. 实现 `theme.toml` 保存即实时刷新的热加载机制；
  3. 生成 500 首假数据列表，打磨 **Windows VSync 物理平滑鼠标滚轮 + 极速点击零延迟高亮**。
- **验收标准（Go / No-Go）**：增量编译稳定在 **5 秒内**，且鼠标滚动顺滑度与点击跟手度让你满意，再进入 Phase 1。

### Phase 1：网易云单源桌面 MVP（2~4 周）
- **目标**：做出第一个你愿意每天用来听歌的桌面端版本。
- **交付物**：
  1. 完成 `mono-core` 统一抽象（`MusicProvider`、`HomeSection`、Local-First SQLite）；
  2. 实现 `mono-provider-netease`（扫码/Cookie 登录、每日推荐、歌单、搜索、歌曲流、逐字歌词）；
  3. 完成 `mono-audio` 播放、缓存、封面异步降采样管线；
  4. 桌面端完成主页原生积木、歌单页、迷你播放栏、**全屏流光歌词页**、系统媒体控制（Windows SMTC / macOS NowPlaying）。

### Phase 2：Mono 统一账号 + 零知识云同步（1~2 周）
- **目标**：打通多设备一键恢复登录态与歌单/进度同步。
- **交付物**：
  1. 在 `mono-core` 中实现 `Argon2id + XChaCha20-Poly1305` 本地加密凭据保险库；
  2. 部署极简 `mono-sync-server`（账号系统 + 密文保险库 + 增量同步）；
  3. 支持跨设备同步聚合歌单、收藏、设置、各平台加密 Cookie 以及播放进度接力。

### Phase 3：移动端（Android 优先）上线（2~4 周）
- **目标**：复用 `mono-core`，实现手机与电脑无缝联动。
- **交付物**：
  1. 通过 `mono-ffi`（UniFFI）将 `mono-core` 编译为 Android `.so` 动态库并生成绑定；
  2. 搭建 `mono-mobile`（React Native 新架构 + Reanimated + FlashList + Skia，或 Jetpack Compose）；
  3. 适配移动端核心能力：后台前台服务保活、锁屏通知栏 MediaSession、蓝牙线控、120Hz 触控手势与流光歌词；
  4. 登录 Mono 主账号，验证「电脑已登网易云 → 手机登录 Mono 瞬间免扫码同步全部歌单与播放进度」。

### Phase 4：多平台聚合与生态完善（长期演进）
- 按统一 `MusicProvider` 接口逐步接入 **QQ 音乐 → Spotify → Apple Music → 本地无损/Navidrome**；
- 上线**跨平台聚合歌单**与**灰歌自动跨平台音源匹配**；
- 引入轻量 JS/WASM 音源插件运行时，实现音源解析脚本在线热更新。

---

## 七、主要技术风险与应对预案

| 风险项 | 具体表现 | 应对策略 |
| :--- | :--- | :--- |
| **GPUI 桌面生态不成熟** | Windows 中文输入法（IME）定位、系统托盘、全局快捷键、原生窗口阴影可能踩坑 | 托盘与全局快捷键使用成熟独立 crate（`tray-icon`、`global-hotkey`），不强依赖 GPUI 内置能力；Phase 0 提前验证中文搜索框输入体验 |
| **16GB 内存编译压力** | Rust 并发编译或链接阶段容易吃满内存导致 OOM | 强制使用 `lld-link`、`debug = "line-tables-only"`、限制并发 `-j`、合理拆分 Workspace crate |
| **音乐平台接口变动与风控** | 网易云 / QQ 音乐非官方接口加密调整、QQ Cookie 过期快 | 严格坚持客户端本地直连（云端不代理请求）；单平台失效隔离；后期用热更新脚本插件解耦易变接口 |
| **Spotify / Apple Music DRM** | 加密流无法直接用开源解码器硬解 | 提前隔离 `MusicProvider` 与 `AudioBackend`，后续按平台规范接入官方 SDK / 合法播放后端 |
| **第三方凭据同步安全** | 云端存储多平台 Cookie/Token 存在隐私敏感性 | 强制端到端零知识加密（服务端只存密文），并提供自托管同步后端 / WebDAV 选项 |
