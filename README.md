# Aperturea

<p align="center">
  <img src="assets/icons/aperturea.png" width="144" alt="Aperturea icon">
</p>

<p align="center"><strong>Native Windows image, RAW, and video viewing for real collections.</strong></p>

<p align="center">
  <a href="README.zh-CN.md">中文文档</a> · <a href="README.en.md">English documentation</a> · <a href="https://github.com/lingluandf/aperturea/releases">Releases</a>
</p>

<p align="center">
  <a href="https://github.com/lingluandf/aperturea/releases"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square" alt="MIT License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built%20with-Rust%202024-orange?style=flat-square&logo=rust" alt="Rust 2024"></a>
</p>

![Aperturea viewer](docs/media/aperturea-real-viewer.png)

## Choose your language

- [中文文档](README.zh-CN.md) — 功能介绍、安装方式、截图与限制
- [English documentation](README.en.md) — features, installation, screenshots, and limitations

## Product snapshot

Aperturea is a Rust 2024 and GPUI-based Windows viewer for large photo libraries, camera RAW files, and common video containers. It combines fast first feedback, thumbnail fallback, directional prefetch, professional inspection, color tools, Windows integration, and a verified update center in one layered desktop application.

The screenshot above uses a generated demo image. No personal photos, private paths, or account data are included in this repository.

## Highlights

| Area | What is included |
| --- | --- |
| Viewing | Current-frame priority, thumbnail fallback, zoom, pan, filmstrip, slideshow, two-up comparison |
| Camera media | RAW+JPG pairing, RAW preview layers, EXIF, camera maker/model, histogram, focus peaking |
| Video | MP4, MOV, MKV, WebM and other supported containers with H.264, HEVC and AV1 paths where the local decoder supports them |
| Color | Exposure, white balance, curves, HSL, dehaze, LUT import/recommendation, optical depth blur, NPU denoise |
| Windows | File associations, single instance activation, drag-out copy, recycle-bin deletion, external editors |
| Reliability | Bounded cache, direction-aware prefetch, stale-request invalidation, atomic export, SHA256-verified update downloads |

## Status

`v1.0.0` is the first full public milestone. Read the [Chinese](README.zh-CN.md) or [English](README.en.md) document for the detailed feature matrix, architecture, build instructions, screenshots, and known limitations.

## License

MIT. See [LICENSE](LICENSE).
