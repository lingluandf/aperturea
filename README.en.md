<div align="center">

<img src="assets/icons/aperturea.png" width="112" height="112" alt="Aperturea">

# Aperturea

**A native Windows photo gallery, camera RAW viewer, and color studio.**

<sub>Built with Rust 2024, GPUI, and Direct3D 11 · Instant browsing · True-aspect gallery · Local NPU / GPU color grading</sub>

<p>
  <a href="https://github.com/lingluandf/aperturea/releases/latest"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square&color=7C6AF6" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI status"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-2024%20%2B%20GPUI-E67E22?style=flat-square" alt="Rust 2024 + GPUI">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square&color=2EA043" alt="MIT License"></a>
</p>

<p>
  <a href="https://github.com/lingluandf/aperturea/releases/latest"><strong>Download v1.5.1</strong></a>
  &nbsp;·&nbsp;
  <a href="#highlights">Highlights</a>
  &nbsp;·&nbsp;
  <a href="#download--install">Download</a>
  &nbsp;·&nbsp;
  <a href="CHANGELOG.md">Changelog</a>
  &nbsp;·&nbsp;
  <a href="README.md">中文主页</a>
</p>

</div>

<br>

<p align="center">
  <img src="docs/media/showcase-gallery.png" alt="Aperturea Unified Gallery in Masonry mode" width="100%">
</p>

<p align="center">
  <sub>↑ True-aspect Masonry Gallery in Darkroom mode — browse photos, camera RAWs, and videos side by side</sub>
</p>

---

## Why Aperturea?

Sometimes you just want to **open a folder from a shoot and glide through your photos** — no catalog imports, no waiting for previews to transcode, and no half-second black flashes when flipping through 45MP RAW files.

Aperturea brings a **true-aspect gallery, RAW inspector, 2-Up comparison view, film & AI color studio, and video player** into one fast, restrained native Windows app. Every adjustment renders non-destructively and exports atomically, leaving your originals strictly untouched.

---

## Highlights

### 1. True-Aspect Gallery · Darkroom & Light Themes

Stop cropping vertical portraits and wide landscapes into rigid squares. Switch effortlessly between **Masonry**, **Justified**, and **Square Grid** layouts with a live card-size slider, instant type-ahead jump, and **drag-out copy straight to your desktop or editing apps**.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase-gallery.png" alt="Darkroom Masonry Gallery" width="100%">
      <br>
      <sub><b>Darkroom · Masonry</b> — lets color and light take center stage</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase-gallery-light.png" alt="Light Justified Gallery" width="100%">
      <br>
      <sub><b>Light Mode · Justified</b> — crisp daylight balance for Windows 11</sub>
    </td>
  </tr>
</table>

- **Fluid shell transitions**: Spring-animated transitions glide between gallery cards and the full-screen viewer (`Enter` / `G` / `Esc`), respecting Windows Reduced Motion preferences.
- **Zero black-screen stalling**: Active-frame decoding priority, immediate thumbnail fallback, direction-aware prefetching, and bounded L1/L2/L3 caches keep even slow SD card readers responsive.

---

### 2. Camera RAW Inspection · EXIF, Histogram & Sharpness

**RAW + JPG pairs** collapse cleanly into a single filmstrip frame—press `Space` to switch live between `JPG`, `RAW Preview`, and `True RAW`. Press `I` to reveal the Inspector with camera/lens EXIF, RGB histogram, and Laplacian sharpness score.

<p align="center">
  <img src="docs/media/showcase-viewer-inspector.png" alt="Single-Image Viewer with EXIF and RGB Histogram Inspector" width="100%">
</p>

- **Broad format support**: JPG, PNG, WebP, TIFF, JXL, HEIC/HIF, plus 20+ camera RAW formats (Nikon NEF, Sony ARW, Canon CR2/CR3, Fujifilm RAF, Leica DNG/RWL, Hasselblad 3FR, and more).
- **Focus & exposure aids**: Toggle **Focus Peaking (`P`)**, **Highlight/Shadow Clipping (`E`)**, and exact **100% physical pixel zoom (`1` / middle click)**.
- **Built-in video playback**: Preview MP4, MOV, MKV, WebM, BRAW, and R3D clips inline without leaving your photo workflow.

---

### 3. 2-Up Side-by-Side Comparison · Effortless Culling

Comparing bursts for critical focus or framing? Press `C` to pin a reference frame on the left while stepping through candidates on the right with **synchronized pan & zoom** and live sharpness delta readout in the Inspector.

<p align="center">
  <img src="docs/media/showcase-compare.png" alt="2-Up Side-by-Side Photo Comparison" width="100%">
</p>

---

### 4. Film Emulation, Pro Grading & Local NPU / GPU AI Studio

Press `A` to open a responsive non-destructive darkroom right beside your photo—no heavy suite required.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase-color-film.png" alt="Film Simulation Library and External LUT Import" width="100%">
      <br>
      <sub><b>Film Library</b> — 20 built-in classic film stocks + live .cube / HaldCLUT import</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase-color-adjust.png" alt="Pro Color Grading Sliders and Live Histogram" width="100%">
      <br>
      <sub><b>Pro Grading</b> — tone, curves, 8-channel HSL, optical bokeh, and AI denoise</sub>
    </td>
  </tr>
</table>

- **~5ms real-time slider feedback**: Proxy preview pipeline keeps continuous exposure and tone drags fluid while full-resolution rendering completes cleanly in the background. Hold `\` anytime for instant before/after comparison.
- **20 classic film stocks + external LUTs**: Kodak 2383 / Portra 400 / CineStill 800T, Fujifilm Classic Chrome / Classic Neg, Leica, Ricoh, monochrome stocks, plus `.cube` & HaldCLUT hot-reloading.
- **Hardware-accelerated local AI**: Routes automatically across **Intel AI Boost NPU**, **DirectML GPU (NVIDIA / AMD / Intel)**, or CPU for **optical portrait depth bokeh** (Depth Anything V2 + MODNet halo-free edges), **DRUNet tiled seamless denoise**, **AI spatial relighting**, and optional OpenAI-compatible Vision LLM grading.

---

### 5. Thoughtful Windows 11 Settings & System Integration

<p align="center">
  <img src="docs/media/showcase-settings-light.png" alt="Aperturea 5-Tab Settings Studio in Light Mode" width="100%">
</p>

- **Clean 5-category Settings Studio (`Ctrl+,`)**: Drag & Pairing, Cache Budgets, File Associations, Appearance, and Smart Color & AI—plus one-click manual **Check for Updates** right in the Settings header and More Menu.
- **Native Windows citizenship & Rollback-Safe Updates**: One-click Open With & non-intrusive file associations, single-instance activation, Recycle Bin deletion, conflict-safe batch rename, external editor handoff, and a **3-tier rate-limit-proof, SHA256-verified in-place updater** (silent installer upgrade / atomic portable hot-swap with automatic `.bak` rollback).

---

## Download & Install

Grab the latest Windows x64 builds from [**GitHub Releases**](https://github.com/lingluandf/aperturea/releases/latest):

| Package | Best For | Notes |
| --- | --- | --- |
| **`Aperturea-1.5.1-Setup-x64.exe`** | **Daily driver (Recommended)** | Inno Setup installer with per-user install option, Open With & file association setup, clean uninstall, and silent in-place upgrades |
| **`Aperturea-1.5.1-Portable-x64.zip`** | **Portable / USB use** | Extract and run immediately with zero system footprint and atomic binary hot-swap updates |
| **`SHA256SUMS.txt`** | **Integrity verification** | SHA256 checksums for all release archives |

---

## Formats, Shortcuts & Build from Source

<details>
<summary><strong>Supported image, RAW, and video formats</strong></summary>

- **Standard & Modern Images**: `JPG` `JPEG` `PNG` `WebP` `GIF` `BMP` `TIFF` `ICO` `QOI` `TGA` `JXL` `SVG` `HEIC` `HIF`
- **Camera RAW**: `NEF` `NRW` `ARW` `SR2` `SRF` `CR3` `CR2` `CRW` `RAF` `DNG` `RAW` `RWL` `ORF` `ORI` `RW2` `PEF` `3FR` `FFF` `IIQ` `SRW` `KDC` `ERF` `MRW` `X3F`
- **Video Containers**: `MP4` `M4V` `MOV` `QT` `MKV` `WebM` `AVI` `TS` `MTS` `M2TS` `MPG` `MPEG` `VOB` `3GP` `OGV` `MXF` `WMV` `ASF` `FLV` `BRAW` `R3D`

</details>

<details>
<summary><strong>Architecture & building from source</strong></summary>

Aperturea uses a strict 7-crate Rust workspace verified by `scripts/check-layers.ps1` (`lumaview-core`, `lumaview-codec`, `lumaview-media`, `lumaview-cache`, `lumaview-adjust`, `lumaview-platform-win`, `lumaview-ui`). Internal crate identifiers and `%APPDATA%\LumaView` stay unchanged for seamless upgrades from earlier builds.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-all.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

</details>

---

## Links & License

- [中文主页](README.md) · [Changelog](CHANGELOG.md) · [Third-Party LUT Notes](THIRD_PARTY_LUTS.md) · [Versioning Policy](VERSIONING.md)
- All screenshots on this page use purpose-generated showcase photography and public demo paths—zero personal photos or private metadata are included.
- Released under the [MIT License](LICENSE).
