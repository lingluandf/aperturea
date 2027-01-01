# Changelog

All notable changes to Aperturea are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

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
