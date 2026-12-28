//! Fast parallel BGRA8 mirror, flip, 90° rotate, ROI viewport crop, and atomic visible-view export.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use lumaview_core::state::TransformState;
use rayon::prelude::*;

use crate::{CodecError, DecodedFrame};

pub fn apply_transform_bgra(frame: &DecodedFrame, tr: TransformState) -> DecodedFrame {
    if tr.is_identity() {
        return frame.clone();
    }
    let src = frame.bgra_pixels.as_slice();
    let mut w = frame.width as usize;
    let mut h = frame.height as usize;

    // Read rotations straight from the shared frame. Only a flip without rotation
    // needs a writable copy of the original pixels.
    let mut cur = match tr.quarter_turns % 4 {
        1 => {
            let mut dst = vec![0u8; src.len()];
            let new_w = h;
            let new_h = w;
            dst.par_chunks_mut(new_w * 4)
                .enumerate()
                .for_each(|(ny, row)| {
                    for nx in 0..new_w {
                        let ox = ny;
                        let oy = h - 1 - nx;
                        let si = (oy * w + ox) * 4;
                        let di = nx * 4;
                        row[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    }
                });
            w = new_w;
            h = new_h;
            dst
        }
        2 => {
            let mut dst = vec![0u8; src.len()];
            dst.par_chunks_mut(w * 4).enumerate().for_each(|(ny, row)| {
                let oy = h - 1 - ny;
                for nx in 0..w {
                    let ox = w - 1 - nx;
                    let si = (oy * w + ox) * 4;
                    let di = nx * 4;
                    row[di..di + 4].copy_from_slice(&src[si..si + 4]);
                }
            });
            dst
        }
        3 => {
            let mut dst = vec![0u8; src.len()];
            let new_w = h;
            let new_h = w;
            dst.par_chunks_mut(new_w * 4)
                .enumerate()
                .for_each(|(ny, row)| {
                    for nx in 0..new_w {
                        let ox = w - 1 - ny;
                        let oy = nx;
                        let si = (oy * w + ox) * 4;
                        let di = nx * 4;
                        row[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    }
                });
            w = new_w;
            h = new_h;
            dst
        }
        _ => src.to_vec(),
    };

    // 2. Apply horizontal mirror
    if tr.flip_h {
        cur.par_chunks_mut(w * 4).for_each(|row| {
            for x in 0..w / 2 {
                let l = x * 4;
                let r = (w - 1 - x) * 4;
                for c in 0..4 {
                    row.swap(l + c, r + c);
                }
            }
        });
    }

    // 3. Apply vertical flip
    if tr.flip_v {
        let row_bytes = w * 4;
        for y in 0..h / 2 {
            let top = y * row_bytes;
            let bot = (h - 1 - y) * row_bytes;
            let (first, second) = cur.split_at_mut(bot);
            first[top..top + row_bytes].swap_with_slice(&mut second[..row_bytes]);
        }
    }

    DecodedFrame {
        width: w as u32,
        height: h as u32,
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        bgra_pixels: Arc::new(cur),
        source: frame.source,
        color_space: frame.color_space.clone(),
    }
}

/// Fast viewport ROI crop (+ optional SIMD resample) for crisp 1:1 inspection of 45MP-100MP images
/// without exceeding GPUI's texture atlas limits.
pub fn crop_roi_bgra(
    frame: &DecodedFrame,
    x: u32,
    y: u32,
    crop_w: u32,
    crop_h: u32,
    out_w: u32,
    out_h: u32,
) -> DecodedFrame {
    if frame.width == 0 || frame.height == 0 || frame.bgra_pixels.is_empty() {
        return frame.clone();
    }
    let sx = x.min(frame.width.saturating_sub(1));
    let sy = y.min(frame.height.saturating_sub(1));
    let cw = crop_w.clamp(1, frame.width - sx);
    let ch = crop_h.clamp(1, frame.height - sy);

    let mut cropped = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (frame.width as usize) * 4;
    let dst_stride = (cw as usize) * 4;

    for row in 0..ch as usize {
        let src_off = ((sy as usize) + row) * src_stride + (sx as usize) * 4;
        let dst_off = row * dst_stride;
        cropped[dst_off..dst_off + dst_stride]
            .copy_from_slice(&frame.bgra_pixels[src_off..src_off + dst_stride]);
    }

    let final_w = out_w.max(1);
    let final_h = out_h.max(1);
    if final_w == cw && final_h == ch {
        return DecodedFrame {
            width: cw,
            height: ch,
            orig_width: frame.orig_width,
            orig_height: frame.orig_height,
            bgra_pixels: Arc::new(cropped),
            source: frame.source,
            color_space: frame.color_space.clone(),
        };
    }

    if let Ok(src_img) = Image::from_vec_u8(cw, ch, cropped.clone(), PixelType::U8x4) {
        let mut dst_img = Image::new(final_w, final_h, PixelType::U8x4);
        let mut resizer = Resizer::new();
        let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
        if resizer.resize(&src_img, &mut dst_img, Some(&opts)).is_ok() {
            return DecodedFrame {
                width: final_w,
                height: final_h,
                orig_width: frame.orig_width,
                orig_height: frame.orig_height,
                bgra_pixels: Arc::new(dst_img.into_vec()),
                source: frame.source,
                color_space: frame.color_space.clone(),
            };
        }
    }

    DecodedFrame {
        width: cw,
        height: ch,
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        bgra_pixels: Arc::new(cropped),
        source: frame.source,
        color_space: frame.color_space.clone(),
    }
}

/// Atomically save the transformed visible frame to PNG/JPG/WebP/BMP/TIFF without touching the original file.
pub fn save_visible_image(frame: &DecodedFrame, dest: &Path) -> Result<(), CodecError> {
    let mut rgba = frame.bgra_pixels.as_ref().clone();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .ok_or_else(|| CodecError::DecodeFailed("保存图像缓冲区无效".into()))?;
    let dyn_img = image::DynamicImage::ImageRgba8(img);

    let ext = dest
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let fmt = match ext.as_str() {
        "jpg" | "jpeg" => image::ImageFormat::Jpeg,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        "tif" | "tiff" => image::ImageFormat::Tiff,
        _ => image::ImageFormat::Png,
    };

    let tmp = dest.with_extension(format!("{ext}.lumaview_tmp"));
    let mut file = fs::File::create(&tmp)?;
    if fmt == image::ImageFormat::Jpeg {
        let rgb = dyn_img.to_rgb8();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 95);
        enc.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    } else {
        dyn_img
            .write_to(&mut file, fmt)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    }
    drop(file);
    fs::rename(&tmp, dest)?;
    Ok(())
}
