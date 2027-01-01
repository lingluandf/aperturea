# Aperturea 中文文档

<p align="right"><a href="README.en.md">English</a></p>

<p align="center"><img src="assets/icons/aperturea.png" width="144" alt="Aperturea 图标"></p>
<p align="center"><strong>面向真实图库、相机 RAW 和视频文件的原生 Windows 查看器。</strong></p>

<p align="center">
  <a href="https://github.com/lingluandf/aperturea/releases"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square" alt="最新版本"></a>
  <a href="https://github.com/lingluandf/aperturea/actions"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square" alt="MIT License"></a>
</p>

![Aperturea 真实查看器截图](docs/media/aperturea-real-viewer.png)

> 截图中的图片是专门为项目生成的合成演示图，不包含个人照片、真实路径或隐私信息。

## Aperturea 是什么

Aperturea 是基于 Rust 2024、GPUI 和 Direct3D 11 的原生 Windows 图片、RAW 与视频查看器。它围绕真实使用场景设计，重点解决大图库连续翻图、低速读卡器冷缓存、相机 RAW、多规格视频、专业检视和安全导出中的等待、黑屏与状态混乱问题。

`v1.0.0` 是第一个完整公开里程碑。项目内部 crate 名称仍保留 `lumaview`，用于兼容已有工程依赖、缓存路径和文件关联协议。

## 重点功能

### 1. 大图库连续浏览

- 当前图片优先解码，首帧未完成时显示当前图片缩略图，不残留上一张。
- 根据用户首次和持续浏览方向调整预取，向前方向获得更大预取窗口，反方向保留较小窗口。
- L1/L2/L3 缓存拥有上限，磁盘缓存闲置超过一小时自动淘汰。
- 旧请求按代次失效，慢速读卡器、冷缓存或连续翻图时避免黑屏。
- 胶片条支持虚拟化、缩略图并发限制和自然排序，为后续图库网格保留独立架构。

![连续浏览与缩略图回退](docs/media/aperturea-real-viewer.png)

### 2. RAW 与专业检视

- JPG/JPEG、PNG、WebP、TIFF、BMP、GIF、ICO、TGA、QOI、JXL、HEIC/HIF 等常见和现代格式。
- NEF、NRW、ARW、SR2、CR2、CR3、RAF、DNG、RW2、ORF、PEF、3FR、IIQ、RWL、SRW、KDC、ERF、MRW、X3F 等相机 RAW 路径。
- RAW+JPG 自动配对，胶片条只显示一次逻辑照片。
- JPG、RAW 预览和真 RAW 图层切换，不修改原片。
- EXIF、相机厂商和机型、镜头、焦距、快门、光圈、ISO、色彩空间、位深、直方图、溢出警示和焦点峰值。

### 3. 视频查看

- MP4、M4V、MOV、MKV、WebM、AVI、TS、MTS、M2TS、MPG、MPEG、VOB、3GP、OGV、MXF、WMV、ASF、FLV、F4V、BRAW、R3D 等容器入口。
- H.264、H.265/HEVC、AV1 等常见编码路径，实际可播放性以文件参数和本机解码器支持为准。
- 播放、暂停、重新播放、拖动进度，拖到时间轴最右端时保持稳定状态。
- 视频解码与图片画布分层，避免视频失败影响照片查看器主流程。

### 4. 调色与 AI 辅助

![Aperturea 调色与工作流示意](docs/media/aperturea-real-viewer.png)

- 曝光、黑色、白色、对比度、阴影、高光、清晰度、纹理、去朦胧。
- 白平衡、色温、色调、灰点吸管、曲线、8 通道 HSL、分离色调、颗粒、暗角和色彩滚降。
- Adobe `.cube` 与 HaldCLUT LUT 导入、热加载和画面识别推荐。
- AI 空间打光、暗光重构、光学景深虚化和 NPU 降噪路径。
- 拖动调色使用预览代理，后台继续做全分辨率渲染，导出采用原子写入，避免半成品覆盖原片。

### 5. Windows 集成

- 文件关联、右键“打开方式”、一键注册全部支持格式。
- 图片直接拖到桌面或资源管理器执行复制导出，拖动过程中显示复制反馈。
- 删除进入回收站，批量重命名带冲突检查和回滚。
- 调用 Lightroom、Photoshop、Capture One 等外部编辑器。
- 单实例窗口和重复打开文件转发，减少多个窗口互相抢占。
- 中文 Inno Setup 安装器、绿色便携包和 SHA256 校验文件。

### 6. 更新中心

- 启动时检查 GitHub Release，发现新版本后显示独立更新窗口。
- 官方 Release asset 失败后按顺序尝试公共镜像候选。
- 下载过程实时显示进度，完成后强制校验 SHA256。
- 校验失败自动删除文件并拒绝运行。
- 安装包需要用户二次点击确认，便携 ZIP 只打开下载目录。
- GitHub 下载可能受中国区网络影响，程序会保留来源和失败状态，不会静默安装未校验文件。

## 架构

| 层 | 职责 |
| --- | --- |
| `lumaview-core` | 扫描、自然排序、RAW+JPG 配对、导航状态、配置和文件策略 |
| `lumaview-codec` | 图片、RAW、视频帧解码、方向、缩放、色彩和图像分析 |
| `lumaview-cache` | 缩略图、展示帧、磁盘缓存、LRU、方向预取和缓存上限 |
| `lumaview-adjust` | 调色、曲线、HSL、LUT、光学虚化、降噪和 AI 调整 |
| `lumaview-platform-win` | 注册表、单实例、拖放、回收站、WinHTTP、NPU/DirectML |
| `lumaview-ui` | GPUI 窗口、画布、胶片条、视频控制、菜单和后台任务编排 |

依赖方向由 `scripts/check-layers.ps1` 检查，重型解码、缓存和模型任务不直接绑进 UI 视图。

## 下载与安装

从 [GitHub Releases](https://github.com/lingluandf/aperturea/releases) 下载 Windows x64 构建产物：

- `Aperturea-1.0.0-Setup-x64.exe`：安装版，适合日常使用和文件关联。
- `Aperturea-1.0.0-Portable-x64.zip`：绿色版，解压后运行。
- `SHA256SUMS.txt`：校验下载文件完整性。

默认安装位置由 Inno Setup 选择，可在安装过程中修改。程序不会修改用户照片原文件，导出和调色覆盖使用原子写入路径。

## 从源码构建

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

## 已知限制

- 视频编码是否硬件加速取决于 Windows、GPU 驱动和源文件参数。
- 公开镜像属于第三方网络服务，下载仍必须通过 SHA256 校验。
- 更新中心目前是下载和确认入口，独立替换、失败回滚和静默更新器仍保持保守策略。
- 图库网格视图正在独立演进，当前查看器的胶片条路径保持稳定。

## 文档与版本

- [英文文档](README.en.md)
- [更新日志](CHANGELOG.md)
- [图库方案](docs/gallery-plan.md)
- [更新中心方案](docs/update-plan.md)
- [第三方 LUT 说明](THIRD_PARTY_LUTS.md)

每个用户可见功能、行为变化、性能改进或修复都提升版本号并创建 GitHub Release。详见 [VERSIONING.md](VERSIONING.md)。

## 许可证

[MIT License](LICENSE)
