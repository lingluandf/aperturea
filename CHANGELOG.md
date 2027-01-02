# Changelog

All notable changes to Aperturea are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [1.5.1] - 2027-01-02

Aperturea 1.5.1 全面打通**防限流 / 国内高可用更新发现、手动检查更新入口、以及带自动回滚的一键原地更新与重启闭环**。

### 新增 (Added)

- **三层防限流 & 国内高可用版本发现机制 (`crates/platform-win/src/update.rs`, `http.rs`)**
  - **主通道（零 API 限流）**：通过 WinHTTP `HEAD` 探测 `github.com/lingluandf/aperturea/releases/latest` 的 302 重定向获取最新版本号，再拉取对应版本的 `SHA256SUMS.txt` 清单，彻底避开 GitHub 匿名 60 次/小时的 REST API 403 限流。
  - **次通道**：回退官方 `api.github.com/.../releases/latest` 获取原生 `digest: sha256:...` 与文件体积元数据。
  - **国内加速兜底**：当直连 GitHub 均不可达时，自动通过实测可用的 4 个公共加速节点（`cdn.gh-proxy.org` / `gh-proxy.com` / `edgeone.gh-proxy.org` / `gh-proxy.org`，已移除失效的 `ghfast.top`）发现版本并强制核对已发布 Release 的 `SHA256SUMS.txt`。
- **一键原地更新、自动重启与异常自动回滚**
  - 自动识别当前运行环境为**安装版**（存在 `unins000.exe`）或**便携版**，分别自动优选 `Setup-x64.exe` 或 `Portable-x64.zip`。
  - 校验通过并二次确认「一键更新并重启 → 确认关闭并更新」后，自动优雅退出当前实例、备份旧版为 `lumaview.exe.bak`，执行安装版静默原地升级（`/VERYSILENT /DIR=...`）或便携版 PE 原子热替换，随后自动重启并恢复更新前正在浏览的照片/图库目录。
  - 内置 1.5 秒启动健康守护：若安装/解压/替换或新版启动失败，自动从 `lumaview.exe.bak` 还原旧版并重新拉起，绝不留坏环境。
- **手动「检查更新」入口**
  - 接入 `UpdateTaskGuard` 防重入状态机，在**偏好设置顶栏**（版本号旁实时展示 `检查更新 / 检查中… / 已是最新 / 发现 vX.Y.Z`）与**顶栏「更多菜单 (`...`)」**中新增随时可点的手动检查更新入口。

### 测试与验证 (Verified)

- 新增真实回滚集成测试（损坏更新包自动还原原二进制并清理 `.bak`）与端到端实网测试（直连拉取真实 GitHub Release → SHA256 校验 → 便携版原子替换 27MB PE 可执行文件）。

---

## [1.5.0] - 2027-01-02

Aperturea 1.5.0 是一次里程碑级版本跃升，正式交付**原画幅统一图库、物理弹簧动效体系、全新 5 分类设置中心、画质与性能全面升级的 NPU / DirectML 本地 AI 调色引擎**，并对桌面图标、应用内 SVG 图标、Windows 安装程序、右键菜单与数十处交互细节做了系统性精修。

### 新增 (Added)

- **统一外壳与原画幅图库工作台 (Unified Gallery)**
  - 正式上线**瀑布流（原画幅错落）**、**等高行（原画幅满宽）**与**经典方格**三种图库视图，保留每张照片的原始画幅比例，不再强制裁切。
  - 新增图库侧栏导航（当前目录、快捷入口、可滚动「最近打开」记录）、底部实时缩略图缩放滑块、多选操作浮层条、900ms 首字母键入快速定位，以及原生拖出到桌面/资源管理器直接复制导出。
  - 引入物理弹簧动效引擎（图库 ↔ 查看器过渡、抽屉平滑进出、设置页签弹性指示条、模态与 Toast 动效），并自动尊重 Windows「减少动态效果」系统设置。
- **全新 5 分类设置中心 (Settings Studio)**
  - 重构为「拖拽与配对 / 高速缓存 / 默认打开方式 / 外观与体验 / 智能调色与 AI」五栏侧边导航，支持窄窗口自动降级、修改即时生效与清除缓存二次确认。
- **本地 NPU / DirectML GPU AI 暗房引擎与胶片滤镜库**
  - 新增**光学级人像景深虚化**：结合 Depth Anything V2 深度估计与 MODNet FP16 人像抠图边缘引导，支持自然/强虚化边缘模式与焦点平面选择，显著消除高反差主体边缘白边/黑边光晕（Halo）。
  - 新增**DRUNet 分块无接缝 AI 降噪**：自动路由 Intel AI Boost NPU、DirectML GPU（NVIDIA/AMD/Intel）或 CPU，结合 YCbCr 色度去噪与纹理保护门控，无拼接缝且支持中途取消。
  - 新增 20 款内置胶片模拟分类滤镜库（柯达、富士、徕卡、理光宾得、黑白）与外部 `.cube` / HaldCLUT 热加载，搭配 8 候选 NIMA 美学评判闭环 AI 大师调色及可选云端 OpenAI 兼容视觉模型接入。
- **Win32 原生窗口图标与 AppUserModelID**
  - 新增 `crates/platform-win/src/window_icon.rs`，启动时注册 `AppUserModelID = "Aperturea.ImageViewer"` 并按当前显示器 DPI 主动设置 `WM_SETICON(ICON_SMALL / ICON_BIG)`，让任务栏、Alt-Tab 与标题栏图标在任意缩放比例下均锐利清晰。

### 优化与性能提升 (Improved & Performance)

- **调色交互与导出吞吐大幅提速**
  - 统一预览代理管线与后台防抖调度，连续拖拽曝光/对比度滑块稳定保持 **~5ms** 级实时响应，避免后台计算阻塞主线程。
  - 针对 500 张大图库压测瓶颈重构编码与 LUT 路径：JPG 导出提速 **60–76×**、45MP 3D LUT 渲染提速 **13.4×**；新增导出限流器 (`ExportRateLimiter`)，彻底消除高频连点导致的卡顿。
- **桌面图标与 PE 文件属性重制**
  - 重制 `assets/icons/aperturea.png`（1024×1024 32-bit RGBA 抗锯齿圆角方徽标，含 Fluent 视觉边距）与 8 层 Windows 11 标准 DPI `aperturea.ico`（16/20/24/32/48/64/128px 32bpp DIB BMP + 256px 无损 PNG），彻底消除浅色桌面下的黑色四角底边，并清理遗留 `lumaview.{ico,png}`。
  - 完善 `crates/ui/build.rs` 中文 PE 元数据（`ProductName=Aperturea`、`FileDescription=Aperturea 图片查看器`、`CompanyName`、`OriginalFilename`）与图标文件变更追踪。
- **应用内 SVG 图标体系重构**
  - 统一所有线性图标的光学线宽，将品牌图标升级为与桌面徽标一致的 6 叶光学光圈；将存储/缓存软盘图标升级为现代硬盘；重绘幻灯片画架、极简排序线、缩放放大镜、窗口双框还原与图库三视图图标；「智能调色与 AI」页签升级为星芒图标。
- **安装程序、文件关联与发布脚本完善**
  - `installer/lumaview.iss` 改为 **UTF-8 BOM + 统一 CRLF** 防止 ANSI 代码页下中文乱码；快捷方式补齐 `AppUserModelID`，注册表补齐 `UninstallDisplayName` 与 `Applications\lumaview.exe`（`FriendlyAppName`/`DefaultIcon`/`SupportedTypes`），清理冗余图标拷贝；修正 `installer/ChineseSimplified.isl` 残留旧品牌字样。
  - `crates/platform-win/src/associations.rs` 对外显示名统一为「Aperturea 图片查看器」，采用无侵入关联策略（不覆盖其它软件已占用的默认打开值），同时保持内部注册表键与 `%APPDATA%\LumaView` 目录 100% 向后兼容。
  - 升级 `scripts/verify-all.ps1`（新增 `-Offline` 与 `git diff --check` 关卡）与 `scripts/package-release.ps1`（新增 PE 版本号一致性检查与缺少 `ISCC.exe` 显式报错）。
- **更新中心体验完善**
  - 独立更新窗口补齐 38px 可拖拽品牌标题栏、关闭按钮、`Esc` 退出、深浅双主题同步与下载期间禁用态保护。
- **项目主页与文档重做**
  - 全面重做中英文 GitHub 项目主页，配齐 7 张全新实机拍摄的 2K 高清无隐私功能截图，展示图库双主题、EXIF 直方图、2-Up 对比、胶片/精调暗房与 5 分类设置中心。

### 修复 (Fixed)

- **GPUI SVG 渲染与双主题对比度修复**
  - 定位并修复 GPUI 0.3 `svg()` 未显式指定 `.text_color(...)` 时不绘制的问题，改用显式前景色与 `.group(...)` + `.group_hover(...)` 方案，确保暗色/浅色主题下所有工具栏按钮、窗口控制键（关闭悬停纯白）、危险删除图标（悬停转红）清晰锐利。
- **交互穿透、Tooltip 与标题栏细节修复**
  - 修复图库模式顶栏 `WindowControlArea::Drag` 包裹返回/前进/面包屑导致系统吞掉点击的问题，将拖拽热区严格限定在末尾空白占位区。
  - 为全部 5 个模态层及菜单遮罩补充 `.occlude()` 与右键/中键吞没，并在画布和图库卡片增加遮罩拦截，杜绝弹窗打开时穿透误操作底层图片。
  - 打开菜单/弹窗及滑块复位时自动清空悬浮 Tooltip，避免提示卡死；底部悬浮 Tooltip 在 Toast 出现时自动避让上移，不重叠遮挡。
- **调色、对比、右键菜单与首次引导边界修复**
  - 修复按住 `\` 对比原图在防抖计算期间被覆盖、以及在对比状态下关闭调色抽屉后画面停留在未调色状态的缺陷。
  - 修复调色面板云端提示词输入框按回车误触发本地 AI 的问题（改为正确调用云端修图）；修复滑块在窄卡片内溢出 6px 与双向滑块零点刻度偏心问题；导出格式箭头随展开状态动态切换上下方向。
  - 修复 2-Up 双图对比激活左侧画布时「另存为」目标错误、单张图片目录仍显示左右翻页箭头、图库 900ms 首字母搜索窗口按 `G` 误退图库、右键菜单删除按钮悬停红底红字及浅色对比度不足、首次引导弹窗旧蓝色残留与 `Esc`/关闭未写入完成标记等问题。
  - 修复 GitHub Actions CI / Release 工作流因 Runner 未预装 `ffmpeg` 导致混排缓存测试失败的问题。

---

## [1.0.0] - 2027-01-01

Aperturea 1.0.0 is the first complete public Windows milestone. It consolidates the image, RAW, video, cache, adjustment, Windows integration, and update-center work completed in the project workspace.

### Added

- Native Windows image, RAW, and video viewer built with Rust 2024, GPUI, and Direct3D 11.
- Broad image and camera RAW coverage with RAW+JPG pairing and switchable RAW layers.
- MP4, MOV, MKV, WebM, BRAW, R3D, and other supported video container paths with play, pause, resume, and seeking.
- Current-frame priority, current-thumbnail fallback, directional prefetch, bounded multi-level cache, stale-request invalidation, and slow-reader black-screen protection.
- Filmstrip virtualization, natural ordering, thumbnail concurrency limits, and cache eviction for large folders.
- EXIF and camera metadata, histogram, clipping warnings, focus peaking, two-up comparison, zoom, pan, slideshow, themes, and shortcuts.
- Exposure, white balance, curves, HSL, dehaze, LUT import/recommendation, optical depth blur, AI lighting, low-light reconstruction, and NPU denoise paths.
- Full-resolution background adjustment rendering and atomic export paths.
- Windows file associations, Open With registration, single-instance activation, drag-out copy, recycle-bin deletion, batch rename, and external editor launching.
- Chinese installer metadata, portable packaging, generated Aperturea icon, and SHA256 checksum support.
- GitHub update center with version check, official-first download, mirror fallback, progress reporting, SHA256 verification, and installation confirmation.
- Separate Chinese and English project documentation with safe generated screenshots.

### Improved

- Layer boundaries are checked with `scripts/check-layers.ps1`.
- Heavy decoding, cache work, adjustment rendering, and model tasks remain outside the UI view layer.
- The release homepage now documents the feature matrix, architecture, screenshots, build steps, release policy, and known limitations.

### Known limitations

- Video hardware acceleration depends on Windows, GPU drivers, and source-file parameters.
- Public download mirrors are third-party services and remain subject to availability.
- The update center verifies and stages downloads but does not silently replace the running executable.
- The virtualized folder gallery continues as a separate follow-up milestone.

## [0.0.1]

The initial public preview branding and packaging work. Historical details remain available in the repository history.
