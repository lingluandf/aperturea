//! Fast SIMD JPEG / raster decoding, reduced-IDCT scaling, SIMD Lanczos3 resize, and moxcms ICC color management.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use lumaview_core::formats::{FormatKind, classify_path, is_jpeg_extension};
use lumaview_media::extract_video_frame_bgra;
use moxcms::{ColorProfile, Layout, TransformOptions};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::raw_full::decode_true_raw;
use crate::raw_preview::{ContainerOrientation, extract_embedded_preview, parse_jpeg_dimensions};
use crate::transform::apply_transform_bgra;
use crate::wic::decode_heif_wic;
use crate::{CodecError, ColorSpaceInfo, DecodeMode, DecodeSource, DecodedFrame};

pub fn decode_display_frame(
    path: &Path,
    max_edge: u32,
    monitor_icc: Option<&[u8]>,
    mode: DecodeMode,
) -> Result<DecodedFrame, CodecError> {
    decode_frame(path, max_edge, monitor_icc, mode, false)
}

pub fn decode_display_frame_at(
    path: &Path,
    max_edge: u32,
    timestamp_ms: u64,
) -> Result<DecodedFrame, CodecError> {
    let info = classify_path(path)
        .ok_or_else(|| CodecError::DecodeFailed("不支持的文件格式".into()))?;
    if info.kind != FormatKind::Video {
        return decode_display_frame(path, max_edge, None, DecodeMode::FastPreview);
    }
    decode_video_frame_at(path, max_edge, timestamp_ms)
}

fn decode_frame(
    path: &Path,
    max_edge: u32,
    monitor_icc: Option<&[u8]>,
    mode: DecodeMode,
    thumbnail: bool,
) -> Result<DecodedFrame, CodecError> {
    let info =
        classify_path(path).ok_or_else(|| CodecError::DecodeFailed("不支持的文件格式".into()))?;

    match info.kind {
        FormatKind::CameraRaw => decode_raw_with_mode(path, max_edge, monitor_icc, mode, thumbnail),
        FormatKind::ModernHeif => resize_bgra_frame(decode_heif_wic(path)?, max_edge),
        FormatKind::ModernVector => resize_bgra_frame(decode_svg(path, max_edge)?, max_edge),
        FormatKind::Video => decode_video_frame_at(path, max_edge, 0),
        FormatKind::StandardRaster => {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if is_jpeg_extension(ext) {
                let bytes = fs::read(path)?;
                let frame = decode_jpeg(
                    &bytes,
                    max_edge,
                    monitor_icc,
                    DecodeSource::Raster,
                    parse_jpeg_dimensions(&bytes),
                    thumbnail,
                )?;
                Ok(apply_orientation_to_frame(
                    frame,
                    read_jpeg_exif_orientation(&bytes),
                ))
            } else if ext.eq_ignore_ascii_case("jxl") {
                decode_jxl(path, max_edge)
            } else {
                decode_generic_raster(path, max_edge)
            }
        }
    }
}

fn decode_video_frame_at(path: &Path, max_edge: u32, timestamp_ms: u64) -> Result<DecodedFrame, CodecError> {
    let raw = extract_video_frame_bgra(path, timestamp_ms, max_edge)
        .map_err(|error| CodecError::DecodeFailed(error.to_string()))?;
    Ok(DecodedFrame {
        width: raw.width,
        height: raw.height,
        orig_width: raw.orig_width,
        orig_height: raw.orig_height,
        bgra_pixels: raw.bgra,
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    })
}

pub fn decode_thumbnail(path: &Path, max_edge: u32) -> Result<DecodedFrame, CodecError> {
    decode_frame(path, max_edge, None, DecodeMode::FastPreview, true)
}

/// Ultra-fast header-only upright `(width, height)` probe with zero pixel decompression:
/// - Reads only the leading 64 KiB of JPEGs (SOF dimensions + EXIF Orientation)
/// - Uses header-only `ImageReader::into_dimensions()` + EXIF Orientation for PNG/WebP/GIF/BMP/TIFF
/// - Falls back to cached video probe or embedded RAW preview dimensions when available
///
/// Enables Frame-0 staggered Masonry / Justified gallery layout with zero jumping cards.
pub fn probe_oriented_dimensions(path: &Path) -> Option<(u32, u32)> {
    let info = classify_path(path)?;
    match info.kind {
        FormatKind::Video => {
            let probe = lumaview_media::get_cached_probe(path)?;
            let (w, h) = (probe.width?, probe.height?);
            (w > 0 && h > 0).then_some((w, h))
        }
        FormatKind::StandardRaster => {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if is_jpeg_extension(ext) {
                use std::io::Read;
                let mut file = fs::File::open(path).ok()?;
                let mut buf = Vec::with_capacity(65_536);
                let _ = file.by_ref().take(131_072).read_to_end(&mut buf).ok()?;
                let (w, h) = parse_jpeg_dimensions(&buf)?;
                let ori = read_jpeg_exif_orientation(&buf);
                let tr = ori.to_transform();
                Some(if tr.quarter_turns % 2 == 1 { (h, w) } else { (w, h) })
            } else {
                let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
                let (w, h) = reader.into_dimensions().ok()?;
                if w == 0 || h == 0 {
                    return None;
                }
                let ori = read_file_exif_orientation(path);
                let tr = ori.to_transform();
                Some(if tr.quarter_turns % 2 == 1 { (h, w) } else { (w, h) })
            }
        }
        FormatKind::CameraRaw => {
            let extracted = extract_embedded_preview(path).ok()?;
            let (w, h) = extracted.jpeg_dims;
            if w == 0 || h == 0 {
                return None;
            }
            let ori = if extracted.exif_in_jpeg {
                read_jpeg_exif_orientation(&extracted.jpeg_bytes)
            } else {
                extracted.orientation
            };
            let tr = ori.to_transform();
            Some(if tr.quarter_turns % 2 == 1 { (h, w) } else { (w, h) })
        }
        FormatKind::ModernHeif | FormatKind::ModernVector => None,
    }
}

/// Probes upright `(width, height)` for a batch of paths in parallel using Rayon
/// without decoding pixel data, so original-aspect-ratio Masonry / Justified galleries
/// lock into exact card proportions on Frame 0.
pub fn probe_oriented_dimensions_batch(paths: &[std::path::PathBuf]) -> Vec<(std::path::PathBuf, u32, u32)> {
    use rayon::prelude::*;
    paths
        .par_iter()
        .filter_map(|p| {
            let (w, h) = probe_oriented_dimensions(p)?;
            Some((p.clone(), w, h))
        })
        .collect()
}

fn decode_raw_with_mode(
    path: &Path,
    max_edge: u32,
    monitor_icc: Option<&[u8]>,
    mode: DecodeMode,
    thumbnail: bool,
) -> Result<DecodedFrame, CodecError> {
    let limit = (max_edge > 0).then_some(max_edge);
    let (extracted, source) = match mode {
        DecodeMode::FastPreview => match extract_embedded_preview(path) {
            Ok(extracted) => (extracted, DecodeSource::RawEmbeddedJpg),
            Err(_) => return decode_true_raw(path, limit),
        },
        DecodeMode::TrueRaw => match decode_true_raw(path, limit) {
            Err(CodecError::UnsupportedRawSensor(_)) => (
                extract_embedded_preview(path)?,
                DecodeSource::RawPreviewOnlyFallback,
            ),
            result => return result,
        },
    };
    let orientation = if extracted.exif_in_jpeg {
        read_jpeg_exif_orientation(&extracted.jpeg_bytes)
    } else {
        extracted.orientation
    };
    let frame = decode_jpeg(
        &extracted.jpeg_bytes,
        max_edge,
        monitor_icc,
        source,
        Some(extracted.jpeg_dims),
        thumbnail,
    )?;
    Ok(apply_orientation_to_frame(frame, orientation))
}

/// Decode pixels as stored. Disk thumbnails are already upright and need no EXIF transform.
pub fn decode_jpeg_bytes_bgra(
    bytes: &[u8],
    max_edge: u32,
    monitor_icc: Option<&[u8]>,
    source: DecodeSource,
) -> Result<DecodedFrame, CodecError> {
    decode_jpeg(
        bytes,
        max_edge,
        monitor_icc,
        source,
        parse_jpeg_dimensions(bytes),
        false,
    )
}

fn decode_jpeg(
    bytes: &[u8],
    max_edge: u32,
    monitor_icc: Option<&[u8]>,
    source: DecodeSource,
    orig_dims: Option<(u32, u32)>,
    thumbnail: bool,
) -> Result<DecodedFrame, CodecError> {
    // Maintain the display threshold and allow reduced IDCT for filmstrip thumbnails.
    let use_reduced_idct = max_edge > 0
        && orig_dims.is_some_and(|(ow, oh)| {
            (thumbnail || (ow as u64) * (oh as u64) > 50_000_000)
                && ow.max(oh) >= max_edge.saturating_mul(2)
        });

    let (pixels, w, h, icc_opt) = if use_reduced_idct {
        let mut jd = jpeg_decoder::Decoder::new(Cursor::new(bytes));
        let target = max_edge.min(u16::MAX as u32) as u16;
        let _ = jd.scale(target, target);
        let raw = jd
            .decode()
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
        let info = jd
            .info()
            .ok_or_else(|| CodecError::DecodeFailed("jpeg-decoder 缺少头信息".into()))?;
        let bgra = convert_jpeg_decoder_to_bgra(&raw, info.pixel_format);
        (
            bgra,
            info.width as u32,
            info.height as u32,
            jd.icc_profile(),
        )
    } else {
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);

        match decoder.decode() {
            Ok(px) => {
                let info = decoder
                    .info()
                    .ok_or_else(|| CodecError::DecodeFailed("JPEG 缺少头信息".into()))?;
                let icc = decoder.icc_profile();
                (px, info.width as u32, info.height as u32, icc)
            }
            Err(_) => {
                // Fallback to jpeg-decoder for unusual progressive/CMYK JPEGs
                let mut jd = jpeg_decoder::Decoder::new(Cursor::new(bytes));
                let raw = jd
                    .decode()
                    .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
                let info = jd
                    .info()
                    .ok_or_else(|| CodecError::DecodeFailed("jpeg-decoder 缺少头信息".into()))?;
                let bgra = convert_jpeg_decoder_to_bgra(&raw, info.pixel_format);
                (
                    bgra,
                    info.width as u32,
                    info.height as u32,
                    jd.icc_profile(),
                )
            }
        }
    };

    let (orig_w, orig_h) = orig_dims.unwrap_or((w, h));
    let mut bgra = pixels;
    let color_space = apply_icc_transform_bgra(&mut bgra, icc_opt.as_deref(), monitor_icc);

    let frame = DecodedFrame {
        width: w,
        height: h,
        orig_width: orig_w,
        orig_height: orig_h,
        bgra_pixels: Arc::new(bgra),
        source,
        color_space,
    };

    resize_bgra_frame(frame, max_edge)
}

fn convert_jpeg_decoder_to_bgra(raw: &[u8], fmt: jpeg_decoder::PixelFormat) -> Vec<u8> {
    match fmt {
        jpeg_decoder::PixelFormat::RGB24 => {
            let mut out = Vec::with_capacity((raw.len() / 3) * 4);
            for c in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[c[2], c[1], c[0], 255]);
            }
            out
        }
        jpeg_decoder::PixelFormat::L8 => {
            let mut out = Vec::with_capacity(raw.len() * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        jpeg_decoder::PixelFormat::CMYK32 => {
            let mut out = Vec::with_capacity(raw.len());
            for c in raw.as_chunks::<4>().0 {
                let (cv, mv, yv, kv) = (c[0] as u32, c[1] as u32, c[2] as u32, c[3] as u32);
                let r = (cv * kv / 255) as u8;
                let g = (mv * kv / 255) as u8;
                let b = (yv * kv / 255) as u8;
                out.extend_from_slice(&[b, g, r, 255]);
            }
            out
        }
        jpeg_decoder::PixelFormat::L16 => {
            let mut out = Vec::with_capacity((raw.len() / 2) * 4);
            for c in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[c[0], c[0], c[0], 255]);
            }
            out
        }
    }
}

fn apply_icc_transform_bgra(
    bgra: &mut [u8],
    src_icc: Option<&[u8]>,
    monitor_icc: Option<&[u8]>,
) -> ColorSpaceInfo {
    let Some(icc_bytes) = src_icc else {
        return ColorSpaceInfo::Srgb;
    };
    let Ok(src_profile) = ColorProfile::new_from_slice(icc_bytes) else {
        return ColorSpaceInfo::Srgb;
    };
    let desc = src_profile
        .description
        .as_ref()
        .map(|d| format!("{d:?}"))
        .unwrap_or_default();
    let desc_upper = desc.to_ascii_uppercase();
    let cs_info = if desc_upper.contains("DISPLAY P3") || desc_upper.contains("DCI-P3") {
        ColorSpaceInfo::DisplayP3
    } else if desc_upper.contains("ADOBE RGB") {
        ColorSpaceInfo::AdobeRgb
    } else if desc_upper.contains("SRGB") || desc_upper.is_empty() {
        ColorSpaceInfo::Srgb
    } else {
        ColorSpaceInfo::CustomIcc(desc)
    };

    let dst_profile = monitor_icc
        .and_then(|b| ColorProfile::new_from_slice(b).ok())
        .unwrap_or_else(ColorProfile::new_srgb);

    if matches!(cs_info, ColorSpaceInfo::Srgb) && monitor_icc.is_none() {
        return cs_info;
    }

    if let Ok(xform) = src_profile.create_transform_8bit(
        Layout::Rgba,
        &dst_profile,
        Layout::Rgba,
        TransformOptions::default(),
    ) {
        // Temporarily swap B<->R in-place, run SIMD moxcms RGBA transform, swap back to BGRA
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let mut dst = vec![0u8; bgra.len()];
        if xform.transform(bgra, &mut dst).is_ok() {
            for px in dst.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            bgra.copy_from_slice(&dst);
        } else {
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }
    }
    cs_info
}

fn decode_jxl(path: &Path, max_edge: u32) -> Result<DecodedFrame, CodecError> {
    let jxl_img = jxl_oxide::JxlImage::builder()
        .open(path)
        .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let render = jxl_img
        .render_frame(0)
        .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let fb = render.image_all_channels();
    let w = fb.width() as u32;
    let h = fb.height() as u32;
    let ch = fb.channels();
    if ch == 0 || w == 0 || h == 0 {
        return Err(CodecError::DecodeFailed("JXL 图像通道或尺寸无效".into()));
    }
    let buf = fb.buf();
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in buf.chunks_exact(ch) {
        let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let (r, g, b, a) = match ch {
            1 => {
                let v = to_u8(px[0]);
                (v, v, v, 255)
            }
            2 => {
                let v = to_u8(px[0]);
                (v, v, v, to_u8(px[1]))
            }
            3 => (to_u8(px[0]), to_u8(px[1]), to_u8(px[2]), 255),
            _ => (to_u8(px[0]), to_u8(px[1]), to_u8(px[2]), to_u8(px[3])),
        };
        bgra.extend_from_slice(&[b, g, r, a]);
    }
    let frame = DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(bgra),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    resize_bgra_frame(frame, max_edge)
}

fn decode_svg(path: &Path, max_edge: u32) -> Result<DecodedFrame, CodecError> {
    let bytes = fs::read(path)?;
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(&bytes, &opt)
        .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let size = tree.size();
    let target = if max_edge > 0 { max_edge } else { 2048 } as f32;
    let scale = (target / size.width().max(size.height()).max(1.0)).clamp(0.25, 8.0);
    let w = (size.width() * scale).round().max(1.0) as u32;
    let h = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| CodecError::DecodeFailed("SVG 画布分配失败".into()))?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut bgra = pixmap.take();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(bgra),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    })
}

fn decode_generic_raster(path: &Path, max_edge: u32) -> Result<DecodedFrame, CodecError> {
    let ori = read_file_exif_orientation(path);
    let dyn_img = image::open(path).map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let rgba = dyn_img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let frame = DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(bgra),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    let frame = resize_bgra_frame(frame, max_edge)?;
    Ok(apply_orientation_to_frame(frame, ori))
}

fn read_file_exif_orientation(path: &Path) -> ContainerOrientation {
    let Ok(file) = fs::File::open(path) else {
        return ContainerOrientation::Normal;
    };
    let mut reader = std::io::BufReader::new(file);
    exif_orientation_tag(&mut reader).unwrap_or_default()
}

pub fn read_jpeg_exif_orientation(bytes: &[u8]) -> ContainerOrientation {
    jpeg_orientation_tag(bytes).unwrap_or_default()
}

pub(crate) fn jpeg_orientation_tag(bytes: &[u8]) -> Option<ContainerOrientation> {
    exif_orientation_tag(&mut Cursor::new(bytes))
}

fn exif_orientation_tag(
    reader: &mut (impl std::io::BufRead + std::io::Seek),
) -> Option<ContainerOrientation> {
    let exif_data = exif::Reader::new().read_from_container(reader).ok()?;
    exif_data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|v| (1..=8).contains(v))
        .map(|v| ContainerOrientation::from_exif(v as u16))
}

pub fn apply_orientation_to_frame(frame: DecodedFrame, ori: ContainerOrientation) -> DecodedFrame {
    let tr = ori.to_transform();
    if tr.is_identity() {
        return frame;
    }
    let mut rotated = apply_transform_bgra(&frame, tr);
    if tr.quarter_turns % 2 == 1 {
        rotated.orig_width = frame.orig_height;
        rotated.orig_height = frame.orig_width;
    }
    rotated
}

pub fn resize_bgra_frame(frame: DecodedFrame, max_edge: u32) -> Result<DecodedFrame, CodecError> {
    if max_edge == 0 || frame.width.max(frame.height) <= max_edge {
        return Ok(frame);
    }
    let scale = max_edge as f64 / frame.width.max(frame.height) as f64;
    let dst_w = ((frame.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((frame.height as f64 * scale).round() as u32).max(1);

    let src_img = ImageRef::new(
        frame.width,
        frame.height,
        &frame.bgra_pixels,
        PixelType::U8x4,
    )
    .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
    // Adaptive anti-aliased downscaling:
    // - Large >=4× thumbnail reductions use fast Box/Bilinear convolution (area-averaged, ~3× faster)
    // - High-res >8MP display proxies use Hamming (zero ringing, ~2× faster than 6-tap Lanczos3)
    // - Standard/moderate resizes retain crisp Lanczos3.
    let src_pixels = (frame.width as u64) * (frame.height as u64);
    let downscale_ratio = frame.width.max(frame.height) as f64 / max_edge.max(1) as f64;
    let filter = if downscale_ratio >= 4.0 && max_edge <= 512 {
        FilterType::Bilinear
    } else if src_pixels > 8_000_000 {
        FilterType::Hamming
    } else {
        FilterType::Lanczos3
    };
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    resizer
        .resize(&src_img, &mut dst_img, Some(&opts))
        .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

    Ok(DecodedFrame {
        width: dst_w,
        height: dst_h,
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        bgra_pixels: Arc::new(dst_img.into_vec()),
        source: frame.source,
        color_space: frame.color_space,
    })
}
