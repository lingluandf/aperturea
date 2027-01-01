# Aperturea English Documentation

<p align="right"><a href="README.zh-CN.md">中文</a></p>

<p align="center"><img src="assets/icons/aperturea.png" width="144" alt="Aperturea icon"></p>
<p align="center"><strong>A native Windows viewer for real photo libraries, camera RAW, and video.</strong></p>

<p align="center">
  <a href="https://github.com/lingluandf/aperturea/releases"><img src="https://img.shields.io/github/v/release/lingluandf/aperturea?display_name=tag&sort=semver&style=flat-square" alt="Latest release"></a>
  <a href="https://github.com/lingluandf/aperturea/actions"><img src="https://img.shields.io/github/actions/workflow/status/lingluandf/aperturea/ci.yml?branch=master&style=flat-square&label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lingluandf/aperturea?style=flat-square" alt="MIT License"></a>
</p>

![Aperturea real viewer screenshot](docs/media/aperturea-real-viewer.png)

> The screenshot uses generated demo art created for this project. It contains no personal photos, private paths, or account data.

## What Aperturea is

Aperturea is a Rust 2024, GPUI, and Direct3D 11 Windows viewer for large photo libraries, camera RAW files, and common video containers. It is built around long browsing sessions rather than a single file preview. The first useful frame, thumbnail fallback, cache policy, professional inspection, color work, video controls, Windows integration, and update verification are separate but connected workflows.

`v1.0.0` is the first full public milestone. Internal crate names remain `lumaview` for compatibility with existing project dependencies, cache paths, and file-association contracts.

## Highlights

### Large-library browsing

- Prioritizes the active file and shows the current thumbnail while the full frame is still loading.
- Never leaves the previous image on screen when navigation advances.
- Learns the browsing direction and gives the forward side a larger prefetch window.
- Keeps L1/L2/L3 cache growth bounded and evicts disk cache entries idle for more than one hour.
- Invalidates stale requests by generation so slow readers and cold caches do not turn into black screens.
- Uses a virtualized filmstrip with bounded thumbnail concurrency and natural ordering.

![Fast browsing and thumbnail fallback](docs/media/aperturea-real-viewer.png)

### RAW and professional inspection

- JPEG, PNG, WebP, TIFF, BMP, GIF, ICO, TGA, QOI, JXL, HEIC/HIF, and other supported image paths.
- Nikon NEF/NRW, Sony ARW/SR2, Canon CR2/CR3, Fujifilm RAF, DNG, RW2, ORF, PEF, 3FR, IIQ, RWL, SRW, KDC, ERF, MRW, X3F, and other camera RAW paths.
- RAW+JPG pairing with one logical filmstrip item and switchable JPG, embedded RAW preview, and true RAW layers.
- EXIF, camera maker and model, lens, focal length, shutter, aperture, ISO, histogram, clipping warnings, focus peaking, color space, bit depth, and render state.

### Video playback

- MP4, M4V, MOV, MKV, WebM, AVI, TS, MTS, M2TS, MPG, MPEG, VOB, 3GP, OGV, MXF, WMV, ASF, FLV, F4V, BRAW, and R3D container paths.
- H.264, H.265/HEVC, AV1, and other common codec paths where the source parameters and local decoder support them.
- Play, pause, resume, and seek to the end of the timeline without corrupting the viewer state.
- Video decoding is separated from the still-image canvas so a video failure does not take down photo viewing.

### Color and AI tools

![Aperturea color workflow](docs/media/aperturea-real-viewer.png)

- Exposure, blacks, whites, contrast, shadows, highlights, clarity, texture, and dehaze.
- White balance, temperature, tint, gray-point picker, curves, eight-channel HSL, split toning, grain, vignette, and color roll-off.
- Adobe `.cube` and HaldCLUT LUT import, hot reload, and scene-aware recommendation.
- AI spatial lighting, low-light reconstruction, optical depth blur, and NPU denoise paths.
- Proxy previews keep sliders responsive while a background full-resolution render completes. Export uses atomic writes.

### Windows integration

- File associations, Open With registration, and one-click registration for supported image, RAW, and video extensions.
- Drag an image to the desktop or Explorer to copy it out, with copy feedback during the drag.
- Recycle-bin deletion, conflict-aware batch rename, and external editor launching.
- Single-instance activation forwards repeated opens to the existing window.
- Chinese Inno Setup installer, portable package, and SHA256 checksum file.

### Verified update center

- Checks GitHub Releases without blocking the first image.
- Shows a dedicated update window when a newer release is found.
- Tries the official release asset first, then configured public proxy candidates.
- Displays live progress and requires SHA256 verification before any install action.
- Rejects and removes mismatched downloads.
- Requires a second confirmation click before running an installer. Portable archives open their download directory.
- Mainland-China downloads may be slower. The source and failure state remain visible, and unverified files are never silently executed.

## Architecture

| Layer | Responsibility |
| --- | --- |
| `lumaview-core` | Scanning, natural sort, RAW+JPG pairing, navigation, configuration, and file policy |
| `lumaview-codec` | Image, RAW, and video decoding, orientation, scaling, color, and analysis |
| `lumaview-cache` | Thumbnails, display frames, disk cache, LRU, directional prefetch, and cache limits |
| `lumaview-adjust` | Color adjustments, curves, HSL, LUTs, optical blur, denoise, and AI adjustments |
| `lumaview-platform-win` | Registry, single instance, drag out, recycle bin, WinHTTP, and NPU/DirectML |
| `lumaview-ui` | GPUI windows, canvas, filmstrip, video controls, menus, and task orchestration |

`scripts/check-layers.ps1` checks dependency direction. Heavy codecs, caches, and model tasks are not embedded directly in view code.

## Download and installation

Download Windows x64 artifacts from [GitHub Releases](https://github.com/lingluandf/aperturea/releases):

- `Aperturea-1.0.0-Setup-x64.exe` for installation and file associations.
- `Aperturea-1.0.0-Portable-x64.zip` for an extracted portable build.
- `SHA256SUMS.txt` to verify the files.

The installer lets you choose the destination. Aperturea does not modify original photos. Export and adjustment replacement use atomic write paths.

## Build from source

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

## Known limitations

- Hardware video acceleration depends on Windows, GPU drivers, and source-file parameters.
- Public mirrors are third-party services. Every downloaded asset is still checked against SHA256.
- The update center currently provides verified download and confirmation. A fully independent replacement updater and rollback path remain intentionally conservative.
- The virtualized folder gallery is evolving separately. The existing viewer and filmstrip stay stable while that work continues.

## More documentation

- [中文文档](README.zh-CN.md)
- [Changelog](CHANGELOG.md)
- [Gallery plan](docs/gallery-plan.md)
- [Update center plan](docs/update-plan.md)
- [Third-party LUT notes](THIRD_PARTY_LUTS.md)

Every user-visible feature, behavior change, performance improvement, or fix increments the version and gets a GitHub Release. See [VERSIONING.md](VERSIONING.md).

## License

[MIT License](LICENSE)
