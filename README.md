# Aperturea

<p align="center">
  <img src="assets/icons/aperturea.png" width="144" alt="Aperturea icon">
</p>

<p align="center"><strong>把打开一张照片，变成进入一整套影像工作流。</strong></p>

<p align="center"><em>A native Windows image, RAW, and video viewer built for real collections.</em></p>

<p align="center">
  <a href="https://github.com/lingluandf/aperturea/releases"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square" alt="License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built%20with-Rust%202024-orange?style=flat-square&logo=rust" alt="Rust 2024"></a>
</p>

<p align="center">
  <a href="#中文">中文</a> · <a href="#english">English</a> · <a href="https://github.com/lingluandf/aperturea/releases">下载 / Download</a>
</p>

![Aperturea real viewer screenshot](docs/media/aperturea-real-viewer.png)

> 这是 Aperturea 的真实窗口截图。打开的图片是专门为项目生成的合成二次元演示图，不包含任何个人照片、真实路径或私密内容。

## 中文

### 一款真正为大图库、相机 RAW 和视频准备的原生查看器

Aperturea 不把“打开图片”当成一次简单的文件预览。它从文件进入、首帧显示、缩略图回退、缓存调度、RAW 图层、专业检视、视频播放到 Windows 系统集成，全部围绕一个目标设计：**让你面对几千张照片和各种相机文件时，依然可以快速、稳定、持续地看下去。**

它使用 Rust 2024、GPUI 和 Direct3D 11 构建。扫描、编解码、缓存、调色、Windows 服务和界面各自分层，重型任务在后台完成，交互主线程保持轻量。

### 你可以用 Aperturea 做什么

#### 打开你手里的各种影像文件

- 常规图片：JPG/JPEG、PNG、WebP、TIFF、BMP、GIF、ICO、TGA、QOI、JXL
- 现代图片：HEIC、HIF，以及 Windows WIC 能处理的相关图像路径
- 相机 RAW：NEF/NRW、ARW/SR2/SRF、CR2/CR3/CRW、RAF、DNG、RAW、RW2、ORF、PEF、3FR、FFF、IIQ、RWL、SRW、KDC、ERF、MRW、X3F 等
- 视频容器：MP4、M4V、MOV、MKV、WebM、AVI、TS、MTS、M2TS、MPG、MPEG、VOB、3GP、OGV、MXF、WMV、ASF、FLV、F4V、BRAW、R3D
- 视频编码路径覆盖 H.264、H.265/HEVC、AV1 等常见拍摄和交付规格，具体文件仍以本机解码器和编码参数为准

#### 看 RAW，不只是看一张嵌入式 JPG

- RAW+JPG 自动配对，胶片条只显示一次逻辑照片
- JPG、RAW 预览和真 RAW 图层可切换
- 保留相机原始文件，不把查看操作写回原片
- 支持相机方向、色彩空间和元数据读取
- 大图和 RAW 采用分辨率层级，不会一上来把整张传感器数据全部塞进显存

#### 翻图时优先看到当前这一张

- 当前图片优先解码，邻近图片后台预取
- 首图未完成时直接显示当前图的缩略图，不显示上一张残留画面
- 低速读卡器或冷缓存下也有缩略图回退，避免黑屏等待
- 缩略图、展示帧和分析结果分开调度，磁盘读写不阻塞画布
- 根据用户向上或向下的浏览方向调整预取窗口
- 缓存拥有明确上限，L3 磁盘缓存闲置超过一小时会自动淘汰

#### 把照片看清楚

- 120Hz 风格的弹簧缩放和惯性平移
- 适应窗口、100% 查看、拖动到四角和超大图片分块上传
- 2-Up 双图对比和同步缩放/平移
- 胶片条、幻灯片播放、上一张/下一张导航
- 深色和浅色主题，以及快捷键速查面板

#### 用专业信息判断一张照片

- EXIF 详细参数
- 相机厂商、机型、镜头、焦距、快门、光圈和 ISO
- RGB 直方图、曝光范围和高光/暗部溢出警示
- 焦点峰值热力图
- 当前图像尺寸、色彩空间、位深和文件信息
- RAW 图层和当前渲染状态清晰可见

#### 从基础调色到 AI 辅助

- 曝光、黑色、白色、对比度、阴影、高光、清晰度、纹理和去朦胧
- 白平衡、色温、色调、灰点吸管和线性光处理
- 曲线、8 通道 HSL、分离色调、颗粒、暗角和色彩滚降
- Adobe `.cube` 与 HaldCLUT LUT 导入和热加载
- AI 画面识别和 LUT 推荐，避免只按审美分数把彩色照片推荐成黑白风格
- AI 空间打光、暗光重构、光学景深和 NPU 降噪路径
- 调整先走预览代理，后台再做全分辨率渲染，导出采用原子写入，避免闪图和半成品覆盖原片

#### 让它真正属于 Windows

- 文件关联和默认打开方式
- 右键“打开方式”注册
- 一键注册全部支持格式
- 将图片直接拖到桌面或资源管理器，执行复制导出
- 删除进入回收站，批量重命名带冲突检查和回滚
- 调用 Lightroom、Photoshop、Capture One 等外部编辑器
- 单实例窗口激活，重复打开文件时复用现有窗口
- 中文安装程序、绿色便携包和 SHA256 校验文件
- GitHub Release 更新中心规划：版本检查、下载进度、校验和失败回滚

### 性能设计

| 场景 | Aperturea 的处理方式 |
|---|---|
| 第一次打开大图 | 先出当前图的可用预览，再补齐高质量展示帧 |
| 连续翻图 | 当前项高优先级，邻近项按方向预取，旧请求按代次丢弃 |
| 读卡器速度慢 | 缩略图回退和独立预览线程先给用户反馈 |
| 超大 RAW | 分辨率层级和可见区域分块，控制显存峰值 |
| 调色拖动 | 低分辨率预览即时响应，全分辨率渲染后台合并 |
| NPU 模型 | 首次加载后复用会话，模型替换会校验文件版本，避免旧会话污染 |

### 项目分层

| 层 | 负责什么 |
|---|---|
| `lumaview-core` | 扫描、自然排序、RAW+JPG 配对、导航状态、文件策略和配置 |
| `lumaview-codec` | 图片/RAW/视频帧解码、方向、缩放、色彩和图像分析 |
| `lumaview-cache` | 缩略图、展示帧、磁盘缓存、LRU、预取和调色帧隔离 |
| `lumaview-adjust` | 调色、曲线、HSL、LUT、光学虚化、降噪和 AI 调整 |
| `lumaview-platform-win` | 注册表、单实例、拖放、回收站、WinHTTP、NPU/DirectML |
| `lumaview-ui` | GPUI 窗口、画布、工具栏、交互、视频控制和后台任务编排 |

图库功能暂时不抢先改动现有查看器。下一阶段会在独立视图中加入虚拟化网格、可调缩略图尺寸、单击选中和双击打开，方案见 [docs/gallery-plan.md](docs/gallery-plan.md)。

更新中心会采用“应用内提醒 + 独立更新器”的方式。GitHub 是版本来源，中国区下载可能较慢时会明确提示并保留手动下载入口，不会静默切换到未知镜像。详细方案见 [docs/update-plan.md](docs/update-plan.md)。

### 下载

从 [GitHub Releases](https://github.com/lingluandf/aperturea/releases) 下载当前 Windows x64 版本：

- 安装版：适合日常使用和文件关联
- 绿色版：解压后直接运行
- `SHA256SUMS.txt`：用于校验下载文件

### 从源码构建

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
```

内部可执行文件名和 crate 名称暂时保留 `lumaview`，这是为了兼容已有文件关联、缓存路径和工程依赖。面向用户的品牌名称统一为 Aperturea。

### 隐私和素材说明

Aperturea 默认只读取用户主动打开的本地文件。仓库中的截图和演示图片全部是合成素材，不包含用户照片、真实文件名、私有目录或账号信息。

### 许可证

本项目使用 [MIT License](LICENSE)。第三方 LUT 说明见 [THIRD_PARTY_LUTS.md](THIRD_PARTY_LUTS.md)。

## English

### One native viewer for the whole imaging workflow

Aperturea is a native Windows image, RAW, and video viewer for photographers, camera users, and serious local libraries. It is designed around what happens after the first double-click: fast first feedback, safe browsing through large folders, reliable RAW layers, professional inspection, color work, video playback, and Windows integration.

Built with Rust 2024, GPUI, and Direct3D 11, Aperturea keeps scanning, codecs, cache, adjustments, Windows services, and UI in separate layers. Heavy work stays in the background while the viewing surface remains responsive.

### What Aperturea covers

- **Image formats**: JPEG, PNG, WebP, TIFF, BMP, GIF, ICO, TGA, QOI, JXL, HEIC, HIF, and supported WIC paths
- **Camera RAW**: Nikon NEF/NRW, Sony ARW/SR2/SRF, Canon CR2/CR3/CRW, Fujifilm RAF, DNG, RAW, RW2, ORF, PEF, 3FR, FFF, IIQ, RWL, SRW, KDC, ERF, MRW, X3F, and more
- **Video containers**: MP4, M4V, MOV, MKV, WebM, AVI, TS, MTS, M2TS, MPG, MPEG, VOB, 3GP, OGV, MXF, WMV, ASF, FLV, F4V, BRAW, and R3D
- **Codecs**: common H.264, H.265/HEVC, and AV1 paths, subject to the source file and local decoder support
- **Fast browsing**: first-frame priority, thumbnail fallback, directional prefetch, multi-level cache, and tiled large-image rendering
- **Professional inspection**: EXIF, camera metadata, histogram, focus peaking, highlight/shadow warnings, RAW+JPG pairing, two-up comparison, zoom, and pan
- **Color workflow**: exposure, white balance, curves, HSL, dehaze, LUT import, AI recommendations, optical depth blur, and NPU denoise
- **Windows integration**: file associations, default app registration, copy-out drag and drop, recycle-bin deletion, batch rename, external editors, and single-instance activation

### Performance principles

Aperturea shows a useful preview before waiting for the ideal frame. It gives the active file priority, prefetches in the direction the user is browsing, bounds cache growth, invalidates stale requests by generation, and keeps preview rendering separate from full-resolution export. The result is a viewer designed for long browsing sessions, cold storage, slow readers, and large camera files.

### Architecture

The workspace is split into `core`, `codec`, `cache`, `adjust`, `platform-win`, and `ui`. Each layer has a narrow responsibility, and `scripts/check-layers.ps1` checks the dependency direction. This makes it possible to extend the gallery, video, or AI pipeline without turning every feature into a dependency on the whole application.

### Status and roadmap

The current public build is a Windows x64 preview. Image viewing, RAW browsing, video entry points, caching, drag and drop, adjustments, and NPU processing are connected and tested. The next major milestone is a virtualized folder gallery with adjustable tile size, click selection, double-click opening, and bounded thumbnail requests. The update center is planned as an in-app release check with a verified standalone updater. GitHub remains the release source, while slow mainland-China downloads are shown honestly with a manual download fallback.

### Screenshots

The repository includes a real viewer capture at [`docs/media/aperturea-real-viewer.png`](docs/media/aperturea-real-viewer.png). The opened image is synthetic demo art generated for this project, so the screenshot is safe to publish.

### Release policy

Every user-visible update is published as a Git tag and GitHub Release. Release notes follow [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and separate features, improvements, fixes, and known limitations.
