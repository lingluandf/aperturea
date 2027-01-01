# Aperturea

<p align="center">
  <img src="assets/icons/aperturea.png" width="128" alt="Aperturea icon">
</p>

<p align="center"><strong>Native speed for serious image libraries.</strong></p>

<p align="center">
  <a href="https://github.com/lingluandf/aperturea/releases"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square" alt="License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built%20with-Rust%202024-orange?style=flat-square&logo=rust" alt="Rust 2024"></a>
</p>

<p align="center">
  <a href="#中文">中文</a> · <a href="#english">English</a> · <a href="https://github.com/lingluandf/aperturea/releases">下载 Releases</a>
</p>

![Aperturea real viewer screenshot](docs/media/aperturea-real-viewer.png)

> The screenshot above is a real Aperturea window opened with a synthetic anime demo image generated for this repository. It contains no personal photo, private path, or user data.

## 中文

Aperturea 是一个面向摄影师、相机用户和大图库工作流的原生 Windows 图片查看器。它使用 Rust 2024、GPUI 和 Direct3D 11 构建，目标是让打开、翻阅、检查和处理大量图片时保持快速、稳定、可预测。

### 主要能力

- **常规图片、RAW 与视频**：JPG、PNG、WebP、TIFF、HEIC/HIF、JXL、GIF、主流相机 RAW，以及 MP4、MOV、MKV、HEVC、AV1 等媒体容器。
- **快速浏览**：首图抢先解码、缩略图占位回退、多级缓存、方向性预取、超大图片分块显示。
- **专业检视**：EXIF、直方图、焦点峰值、高光/暗部警示、RAW+JPG 配对、双图对比、缩放和平移。
- **调色工具**：曝光、白平衡、对比度、曲线、HSL、去朦胧、LUT、AI 推荐、光学景深和降噪路径。
- **Windows 集成**：文件关联、默认打开方式、拖出复制、回收站删除、批量重命名、外部编辑器和单实例窗口。
- **可维护架构**：扫描、编解码、缓存、平台集成、调色和 UI 分层，便于继续扩展图库和视频功能。

### 当前状态

当前公开版本是 Windows x64 预览版。基础图片查看、RAW 浏览、视频入口、缓存、拖放、调色和 NPU 处理链已经接入，图库网格正在按虚拟化方案继续推进。

### 下载与安装

从 [GitHub Releases](https://github.com/lingluandf/aperturea/releases) 下载 Windows x64 包。

```powershell
# 绿色运行
.\lumaview.exe "D:\Photos\IMG_0001.JPG"

# 从源码构建
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-all.ps1
```

内部可执行文件名和 crate 名称暂时保留 `lumaview`，这是为了避免破坏已有的文件关联、缓存路径和工程依赖。面向用户的产品名称统一为 Aperturea。

### 架构

| 层 | 责任 |
|---|---|
| `lumaview-core` | 扫描、排序、配对、导航状态和文件操作策略 |
| `lumaview-codec` | 图片、RAW、视频帧解码、色彩和尺寸处理 |
| `lumaview-cache` | 缩略图、展示帧、磁盘缓存和方向性预取 |
| `lumaview-adjust` | 调色、LUT、光学景深、降噪和 AI 调整 |
| `lumaview-platform-win` | Windows 注册表、拖放、单实例、NPU/DirectML 和系统操作 |
| `lumaview-ui` | GPUI 窗口、画布、工具栏、交互和异步任务编排 |

图库设计方案见 [docs/gallery-plan.md](docs/gallery-plan.md)。

### 开发环境

- Windows 10/11 x64
- Rust stable，支持 Edition 2024
- MSVC Build Tools 与 Windows SDK
- 可选 Inno Setup 6，用于生成安装程序

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
```

### 隐私

Aperturea 默认只读取用户主动打开的本地文件。仓库中的截图和演示图片均为合成素材，不包含用户照片、文件名、真实路径或账号信息。

### 许可证

本项目使用 [MIT License](LICENSE)。第三方 LUT 说明见 [THIRD_PARTY_LUTS.md](THIRD_PARTY_LUTS.md)。

## English

Aperturea is a native Windows image viewer for photographers, camera users, and large local libraries. Built with Rust 2024, GPUI, and Direct3D 11, it is designed to make opening, browsing, inspecting, and processing large collections feel fast and predictable.

### Highlights

- **Images, RAW, and video**: JPEG, PNG, WebP, TIFF, HEIC/HIF, JXL, GIF, major camera RAW formats, and common MP4, MOV, MKV, HEVC, and AV1 containers.
- **Fast browsing**: first-frame priority, thumbnail fallback, multi-level caching, directional prefetch, and tiled rendering for very large images.
- **Professional inspection**: EXIF, histogram, focus peaking, highlight/shadow warnings, RAW+JPG pairing, two-up comparison, zoom, and pan.
- **Color tools**: exposure, white balance, contrast, curves, HSL, dehaze, LUTs, AI recommendations, optical depth blur, and denoise paths.
- **Windows integration**: file associations, default-app registration, copy-out drag and drop, recycle-bin deletion, batch rename, external editors, and single-instance activation.
- **Layered architecture**: scanning, codecs, cache, platform services, adjustments, and UI remain separate so new gallery and video features can grow without coupling everything together.

### Project status

The current public build is a Windows x64 preview. Core image viewing, RAW browsing, video entry points, caching, drag and drop, adjustments, and NPU processing are connected. The virtualized gallery grid is the next major UI milestone.

### Download

Download the latest Windows x64 package from [GitHub Releases](https://github.com/lingluandf/aperturea/releases).

### Roadmap

- Virtualized folder gallery with adjustable tile size
- Larger-library incremental scan and gallery prefetch tuning
- More complete video timeline and metadata inspection
- Signed Windows installer and automated update channel

## Screenshots

The repository includes a real viewer capture at [`docs/media/aperturea-real-viewer.png`](docs/media/aperturea-real-viewer.png). The opened image is synthetic demo art generated for this project, so the screenshot is safe to publish.

## Release policy

Every user-visible update is published as a Git tag and GitHub Release. Release notes follow [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and separate new features, improvements, fixes, and known limitations.
