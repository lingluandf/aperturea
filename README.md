<div align="center">

<img src="assets/icons/aperturea.png" width="112" height="112" alt="Aperturea">

# Aperturea

**为照片而生的原生 Windows 图库、相机 RAW 查看器与暗房工作室**

<sub>以 Rust 2024、GPUI 与 Direct3D 11 打造的轻量原生桌面应用 · 启动即显 · 丝滑翻片 · 本地 AI 调色</sub>

<p>
  <a href="https://github.com/lingluandf/aperturea/releases/latest"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square&color=7C6AF6" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI status"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-2024%20%2B%20GPUI-E67E22?style=flat-square" alt="Rust 2024 + GPUI">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square&color=2EA043" alt="MIT License"></a>
</p>

<p>
  <a href="https://github.com/lingluandf/aperturea/releases/latest"><strong>立即下载 v1.5.1</strong></a>
  &nbsp;·&nbsp;
  <a href="#功能一览">功能一览</a>
  &nbsp;·&nbsp;
  <a href="#下载与安装">安装说明</a>
  &nbsp;·&nbsp;
  <a href="CHANGELOG.md">更新日志</a>
  &nbsp;·&nbsp;
  <a href="README.en.md">English</a>
</p>

</div>

<br>

<p align="center">
  <img src="docs/media/showcase-gallery.png" alt="Aperturea 统一图库与原画幅瀑布流视图" width="100%">
</p>

<p align="center">
  <sub>↑ 暗色暗房模式下的原画幅瀑布流图库 · 支持照片、相机 RAW 与视频混排预览</sub>
</p>

---

## 为什么做 Aperturea？

很多时候，我们只是想**干净、顺手、不卡顿地看完一趟旅拍的照片**——不用先建目录库、不用等导入转码、也不用忍受翻一张 RAW 黑屏半秒的迟滞。

Aperturea 把**轻量图库浏览、专业 RAW 检视、双图挑片对比、胶片与 AI 调色、视频播放**收进一个克制而统一的 Windows 原生窗口里。点开文件夹就能直接看，滑块拖动即时响应，所有调色均非破坏性预览，绝不悄悄改动你的原片。

---

## 功能一览

### 1. 尊重原画幅的流畅图库 · 深浅双主题随心切换

不用再把竖拍人像和宽幅风光硬裁成正方形。Aperturea 提供**瀑布流（原画幅错落）**、**等高行（原画幅满宽）**与**经典方格**三种布局，搭配实时卡片缩放滑块、首字母键入秒定位，以及**直接拖拽照片到桌面或剪辑软件完成复制**，浏览成百上千张照片依然跟手。

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase-gallery.png" alt="暗色暗房 · 瀑布流原画幅" width="100%">
      <br>
      <sub><b>暗色暗房 · 瀑布流（原画幅）</b> — 专注照片本身光影色彩</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase-gallery-light.png" alt="浅色明室 · 等高行原画幅" width="100%">
      <br>
      <sub><b>浅色明室 · 等高行（原画幅）</b> — 贴合 Windows 11 日间桌面观感</sub>
    </td>
  </tr>
</table>

- **平滑过渡**：双击或回车即可从图库卡片弹性过渡至大图查看器，按 `G` 或 `Esc` 随时回到原位置。
- **快而不黑屏**：当前图优先解码 + 缩略图即时兜底 + 方向感知预取 + L1/L2/L3 有界缓存，慢速读卡器与冷缓存也不掉链子。
- **原生拖放**：单选或多选照片后，可直接拖出到桌面、资源管理器、微信或外部设计软件，无损复制导出。

---

### 2. 相机 RAW 专业检视 · EXIF、直方图与锐度一眼掌握

自动合并同一快门的 **RAW + JPG** 配对照片，胶片条只占一格，按空格即可在 `JPG`、`RAW 预览` 与 `真 RAW` 之间即时切换。按下 `I` 展开信息抽屉，机身、镜头、快门、光圈、ISO、色彩空间、RGB 直方图与拉普拉斯锐度评分尽收眼底。

<p align="center">
  <img src="docs/media/showcase-viewer-inspector.png" alt="单图查看器与 EXIF / RGB 直方图检视抽屉" width="100%">
</p>

- **广覆盖格式**：支持 JPG / PNG / WebP / TIFF / JXL / HEIC 等常见与现代图片，以及尼康 NEF、索尼 ARW、佳能 CR2/CR3、富士 RAF、徕卡 DNG/RWL、哈苏 3FR 等 20+ 相机 RAW 格式。
- **摄影辅助叠加**：一键开启**焦点峰值热力图 (`P`)** 与**高光/暗部溢出警示 (`E`)**，放大至 100% 物理像素 (`1` 或鼠标中键) 核对合焦细节。
- **流畅视频预览**：支持 MP4 / MOV / MKV / WebM / BRAW / R3D 等主流视频容器，播放、暂停、静音与拖动进度条与看图体验无缝衔接。

---

### 3. 2-Up 双图同屏对比 · 连拍挑片不再来回切换

连拍十几张人像或风光，哪张眼睛更实、构图更稳？按下 `C` 即可将参考图钉选在左侧，右侧自由翻阅候选照片，**双图同步缩放与平移**，配合信息栏自动给出的锐度差值参考，几秒钟就能挑出最佳成片。

<p align="center">
  <img src="docs/media/showcase-compare.png" alt="2-Up 双图同屏对比" width="100%">
</p>

---

### 4. 胶片模拟、专业精调与本地 NPU / GPU 暗房引擎

无需打开庞大笨重的后期软件，按下 `A` 就能在同一窗口里完成色彩微调与风格化出片。

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase-color-film.png" alt="胶片滤镜库与外部 LUT 导入" width="100%">
      <br>
      <sub><b>胶片滤镜库</b> — 内置 20 款经典胶片模拟 + 外部 .cube / HaldCLUT 热加载</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase-color-adjust.png" alt="专业暗房精调与实时直方图" width="100%">
      <br>
      <sub><b>暗房精调</b> — 光影、曲线、8 通道 HSL、光学景深虚化与 AI 降噪</sub>
    </td>
  </tr>
</table>

- **毫秒级实时拖拽**：高响应代理管线让曝光、对比度等滑块拖拽保持 ~5ms 级实时画面反馈，按住 `\` 随时对比原图，后台自动完成全分辨率无损渲染。
- **20 款内置胶片 + 自定义 LUT**：涵盖柯达 2383 / Portra 400 / CineStill 800T、富士 Classic Chrome / Classic Neg、徕卡、理光宾得与经典黑白胶片，支持直接导入外部 `.cube` 与 HaldCLUT。
- **本地 NPU / DirectML GPU 智能引擎**：支持 Intel AI Boost NPU 与 NVIDIA/AMD/Intel DirectML GPU 加速，提供**光学景深人像虚化**（Depth Anything V2 + MODNet 边缘防光晕）、**DRUNet 分块无接缝降噪**、**AI 空间打光与暗光重构**，并可选配云端 OpenAI 兼容视觉模型。
- **安全导出不改原片**：支持 PNG / JPEG / TIFF 无损或高质量导出，采用原子写入路径与防误触保护，绝不破坏原始文件。

---

### 5. 为 Windows 11 精雕细琢的设置与桌面集成

<p align="center">
  <img src="docs/media/showcase-settings-light.png" alt="Aperturea 5 分类设置中心（浅色主题）" width="100%">
</p>

- **清晰直观的 5 分类设置中心 (`Ctrl+,`)**：拖拽与配对、高速缓存、默认打开方式、外观与体验、智能调色与 AI 一目了然，顶栏与「更多菜单」随时可点击「检查更新」，改动即时生效。
- **原生 Windows 集成**：一键注册文件关联与右键「打开方式」、单实例窗口复用、安全删入回收站、批量重命名冲突检查与回滚、一键调用 Lightroom / Photoshop / Capture One 等外部编辑器。
- **一键原地更新与自动回滚**：三层防限流与国内加速节点发现机制，强制 **SHA256 完整性校验**；安装版支持静默原地升级、便携版支持原子热替换并自动恢复当前浏览，异常时自动从 `.bak` 备份回滚至原版本。

---

## 下载与安装

前往 [**GitHub Releases**](https://github.com/lingluandf/aperturea/releases/latest) 获取最新的 Windows x64 构建产物：

| 版本 | 适用场景 | 说明 |
| --- | --- | --- |
| **`Aperturea-1.5.1-Setup-x64.exe`** | **日常主力（推荐）** | 中文 Inno Setup 安装向导，支持单用户免管理员安装，自动注册右键「打开方式」与文件关联，支持干净卸载与后续一键原地升级 |
| **`Aperturea-1.5.1-Portable-x64.zip`** | **免安装 / U 盘随身** | 解压即用的单文件绿色版，支持后续一键热替换升级，配置与缓存独立存放 |
| **`SHA256SUMS.txt`** | **文件完整性校验** | 用于核验下载的安装包与便携包哈希值 |

> **系统要求**：Windows 10 / 11 (64-bit)，支持 Direct3D 11 的显卡即可流畅运行；AI 景深与降噪支持自动路由至 Intel NPU、DirectML GPU 或 CPU。

---

## 支持格式与常用快捷键

<details>
<summary><strong>展开查看全部支持的图像、RAW 与视频格式</strong></summary>

- **常见与现代图像**：`JPG` `JPEG` `PNG` `WebP` `GIF` `BMP` `TIFF` `ICO` `QOI` `TGA` `JXL` `SVG` `HEIC` `HIF`
- **相机 RAW**：`NEF` `NRW` `ARW` `SR2` `SRF` `CR3` `CR2` `CRW` `RAF` `DNG` `RAW` `RWL` `ORF` `ORI` `RW2` `PEF` `3FR` `FFF` `IIQ` `SRW` `KDC` `ERF` `MRW` `X3F`
- **视频容器**：`MP4` `M4V` `MOV` `QT` `MKV` `WebM` `AVI` `TS` `MTS` `M2TS` `MPG` `MPEG` `VOB` `3GP` `OGV` `MXF` `WMV` `ASF` `FLV` `BRAW` `R3D`（硬件解码取决于系统与显卡驱动支持）

</details>

<details>
<summary><strong>展开查看常用快捷键速查（应用内按 <code>F1</code> 或 <code>?</code> 随时查看）</strong></summary>

| 快捷键 | 功能 | 快捷键 | 功能 |
| --- | --- | --- | --- |
| `G` | 图库 ↔ 单图查看器切换 | `A` | 打开 / 关闭调色抽屉 |
| `←` / `→` | 上一张 / 下一张 | `\` | 按住对比调色前原图 |
| `0` / 双击 | 适应窗口 | `I` | EXIF 与直方图信息抽屉 |
| `1` / 中键 | 100% 原始像素 | `C` | 2-Up 双图同屏对比 |
| `Space` / `T` | 切换 JPG / RAW 预览 / 真 RAW（视频为播放/暂停） | `P` / `E` | 焦点峰值 / 溢出警示 |
| `R` / `Shift+R` | 顺时针 / 逆时针旋转 90° | `Shift+G` | 展开 / 收起底部胶片条 |
| `L` | 深色暗房 ↔ 浅色明室 | `F5` / `F11` | 幻灯片播放 / 全屏 |
| `Ctrl+,` | 打开偏好设置 | `Ctrl+Z` / `Ctrl+S` | 撤销调色 / 导出副本 |

</details>

---

## 开发者与源码构建

<details>
<summary><strong>展开查看 Crate 分层架构与本地构建命令</strong></summary>

Aperturea 采用严格的 7 层 Rust Workspace 架构，并通过 `scripts/check-layers.ps1` 自动守护依赖边界，确保重型解码、缓存与 AI 推理完全独立于 UI 视图层：

| Crate | 职责 |
| --- | --- |
| `lumaview-core` | 目录扫描、自然排序、RAW+JPG 配对、导航状态、快捷键与配置策略 |
| `lumaview-codec` | 图片、相机 RAW 解码、色彩管理、EXIF 解析与图像分析 |
| `lumaview-media` | 独立视频探测与流式解码播放通道 |
| `lumaview-cache` | L1/L2/L3 多级有界缓存、方向感知预取、代次失效与持久化索引 |
| `lumaview-adjust` | 非破坏性调色管线、曲线、HSL、LUT、光学景深、NPU/DirectML 降噪与 AI 精修 |
| `lumaview-platform-win` | Win32 文件关联、图标与 AppUserModelID、拖出复制、回收站、WinHTTP 与硬件加速 |
| `lumaview-ui` | GPUI 0.3 原生窗口、图库、查看器画布、弹簧动效与异步任务编排 |

> 注：内部 crate 名称与 `%APPDATA%\LumaView` 目录沿用历史标识，确保旧版用户的配置、缓存与文件关联平滑无感升级。

```powershell
# 一键运行依赖边界、单元测试、Clippy 零警告、格式检查与 Release 编译
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-all.ps1

# 打包便携版 ZIP、Inno Setup 安装程序与 SHA256SUMS.txt
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

</details>

---

## 相关文档与协议

- [English Documentation](README.en.md) · [详细更新日志 (CHANGELOG)](CHANGELOG.md) · [第三方 LUT 说明](THIRD_PARTY_LUTS.md) · [版本规范](VERSIONING.md)
- 主页所有截图均使用专为本项目制作的演示素材与公开演示路径拍摄，不包含任何个人照片或隐私信息。
- 本项目基于 [MIT License](LICENSE) 开源。
