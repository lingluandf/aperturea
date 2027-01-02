# Aperturea v1.5.0

## 中文更新日志

`Aperturea v1.5.0` 是一次里程碑式升级，正式交付**原画幅统一图库、物理弹簧动效体系、5 分类偏好设置中心、全面提速的 NPU / DirectML 本地 AI 调色与胶片暗房**，并对桌面图标、应用内 SVG 图标、Windows 安装程序与交互边界细节完成了系统性打磨。

### 核心新功能

- **原画幅统一图库工作台**：正式支持**瀑布流（原画幅错落）**、**等高行（原画幅满宽）**与**经典方格**三种布局，保留照片原生画幅比例；支持缩略图实时缩放、侧栏快捷目录与可滚动最近打开列表、900ms 首字母键入跳转、多选操作条，以及原生拖拽照片到桌面或外部软件直接复制导出。
- **统一外壳与物理弹簧动效**：全应用统一为 Aperturea Violet 视觉体系，覆盖图库 ↔ 查看器过渡、抽屉平滑展开、设置中心页签弹性指示条、模态与 Toast 进出场，并自动响应系统「减少动态效果」选项。
- **全新 5 分类设置中心 (`Ctrl+,`)**：重构为「外观与体验 / 拖拽与配对 / 智能调色与 AI / 高速缓存 / 系统与更新」，支持窄窗自适应、修改即时生效与安全二次确认。
- **光学人像景深虚化 & DRUNet 无接缝 AI 降噪**：接入 Depth Anything V2 + MODNet FP16 人像边缘引导，消除高反差边缘白边/黑边光晕；DRUNet 分块降噪支持 Intel AI Boost NPU、DirectML GPU（NVIDIA/AMD/Intel）与 CPU 自动路由，无接缝且可中途取消。
- **20 款经典胶片模拟 + AI 大师闭环**：内置柯达、富士、徕卡、理光宾得、黑白等分类滤镜库，支持外部 `.cube` / HaldCLUT 热加载、8 候选 NIMA 美学评判本地 AI 大师调色，以及可选云端 OpenAI 兼容视觉模型接口。

### 性能与体验提升

- **实时拖拽 5ms 级响应**：代理管线与后台防抖重构，曝光/对比度滑块连续拖拽稳定在 ~5ms；彻底修复按住 `\` 对比原图在防抖期被覆盖或关闭抽屉后未还原的问题。
- **大图库导出性能跃升**：500 张实测压测优化后，JPG 导出提速 **60–76×**、45MP 3D LUT 渲染提速 **13.4×**，并加入导出限流保护防高频连点卡顿。
- **桌面图标与 Win32 系统集成升级**：重制真透明 32-bit RGBA 抗锯齿圆角方徽标与 8 层 Windows 11 标准 DPI 图标（16–256px），消除浅色桌面黑底四角；新增 `AppUserModelID = "Aperturea.ImageViewer"` 绑定、按 DPI 发送 `WM_SETICON(ICON_SMALL/BIG)` 与完整中文 PE 文件属性。
- **应用内 SVG 图标与双主题对比度精修**：统一线性图标光学线宽，品牌标升级为 6 叶光圈，软盘图标替换为现代硬盘，重绘幻灯片画架、排序线、放大镜与窗口还原双框图标；基于 GPUI `group_hover` 确保深浅双主题下所有按钮、关闭 `×` 与危险删除图标均有高对比度悬停反馈。
- **安装程序与交互细节打磨**：Inno Setup 脚本升级 UTF-8 BOM + CRLF 防中文乱码，补齐 `AppUserModelID` 与 `Applications\lumaview.exe` 注册，采用无侵入式文件关联（不覆盖其它软件默认设置）；修复图库顶栏拖拽热区吞点击、模态层点击穿透、Tooltip 避让 Toast、更新中心自定义标题栏与双主题同步、2-Up 左侧另存、云端输入框回车误调本地 AI 等 20+ 处细节问题。

### 构建产物

- `Aperturea-1.5.0-Setup-x64.exe` — Windows x64 中文安装程序（推荐，含右键「打开方式」与文件关联）
- `Aperturea-1.5.0-Portable-x64.zip` — Windows x64 绿色便携压缩包（解压即用）
- `SHA256SUMS.txt` — 发布产物 SHA256 校验清单

---

## English Release Notes

`Aperturea v1.5.0` is a major milestone delivering the **True-Aspect Unified Gallery, spring motion system, 5-tab Settings Studio, hardware-accelerated NPU / DirectML AI grading & film studio**, alongside comprehensive craftsmanship polish across desktop icons, in-app SVG iconography, Windows installer packaging, and interaction edge cases.

### Highlights

- **Unified True-Aspect Gallery**: Browse photo & video folders in **Masonry**, **Justified**, or **Square Grid** layouts with live thumbnail scaling, scrollable recent folders, 900ms type-ahead navigation, multi-select action bar, and native drag-out copy to Desktop/Explorer.
- **Unified Shell & Spring Motion**: Cohesive Aperturea Violet chrome with spring transitions across gallery-to-viewer navigation, drawers, settings tabs, modals, and toasts, respecting Windows Reduced Motion.
- **5-Tab Settings Studio (`Ctrl+,`)**: Reorganized into Appearance, Drag & Pairing, Smart Color & AI, Cache, and System & Updates with narrow-window fallback and live persistence.
- **Pro Color, Film Stocks & Local NPU/DirectML AI**: ~5ms live exposure/tone drag previews, 20 built-in film stocks + `.cube`/HaldCLUT hot-reload, Depth Anything V2 + MODNet halo-free optical portrait bokeh, DRUNet tiled seamless denoise (Intel NPU / DirectML GPU / CPU), and 60–76× faster JPEG export / 13.4× faster 45MP 3D LUT processing.
- **Desktop Icon, Installer & Micro-Interaction Polish**: Rebuilt true-alpha 32-bit RGBA app icon & 8-layer Windows 11 DPI `.ico`, added `AppUserModelID` + DPI-aware `WM_SETICON`, updated Inno Setup to UTF-8 BOM + non-intrusive file associations, fixed GPUI `svg()` hover contrast in both Light and Dark themes, sealed modal/menu click-through, and polished 20+ UI edge cases.

### Artifacts

- `Aperturea-1.5.0-Setup-x64.exe`
- `Aperturea-1.5.0-Portable-x64.zip`
- `SHA256SUMS.txt`

### Known Limitations

- Hardware-accelerated video decoding depends on Windows, GPU drivers, and source stream parameters.
- Public download mirrors in the Update Center are third-party services; every download is strictly verified against `SHA256SUMS.txt` before launch.
- The Update Center stages verified installers and asks for explicit confirmation rather than silently replacing the running executable.
