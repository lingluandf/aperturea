//! Fast parallel BGRA8 mirror, flip, 90° rotate, ROI viewport crop, and atomic visible-view export.

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::ImageEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use lumaview_core::state::TransformState;
use rayon::prelude::*;

use crate::{CodecError, DecodedFrame};

/// Runs CPU-intensive background export work (full-res color grading + JPEG/PNG encoding)
/// inside a dedicated core-capped Rayon pool reserving at least 2 logical cores for the
/// 120Hz GPUI/D3D11 UI thread and Windows event loop, eliminating UI stutter during 45MP exports.
pub fn run_on_export_pool<F, R>(f: F) -> R
where
    F: FnOnce() -> R + Send,
    R: Send,
{
    static EXPORT_POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = EXPORT_POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let threads = cpus.saturating_sub(2).clamp(2, 8);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("lumaview-export-{i}"))
            .build()
            .ok()
    });
    if let Some(pool) = pool {
        pool.install(f)
    } else {
        f()
    }
}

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

/// Resolves a non-colliding export file path inside `dir`, appending `_1`, `_2`, ...
/// when the base filename already exists so earlier exports are never silently overwritten.
pub fn resolve_unique_export_path(dir: &Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let ext = ext.trim_start_matches('.');
    let base = dir.join(format!("{stem}-adjusted.{ext}"));
    if !base.exists() {
        return base;
    }
    for n in 1u32..10_000 {
        let candidate = dir.join(format!("{stem}-adjusted_{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    dir.join(format!("{stem}-adjusted_{nanos}.{ext}"))
}

/// Atomically reserves a strictly unique export destination inside `dir` using OS-level
/// `create_new(true)` (`CREATE_NEW` on NTFS), eliminating filename race collisions when
/// multiple background exports run concurrently. Callers should remove the placeholder if
/// export fails before `save_visible_image_*` replaces it via atomic rename.
pub fn reserve_unique_export_path(
    dir: &Path,
    stem: &str,
    ext: &str,
) -> Result<std::path::PathBuf, CodecError> {
    let ext = ext.trim_start_matches('.');
    for n in 0u32..10_000 {
        let candidate = if n == 0 {
            dir.join(format!("{stem}-adjusted.{ext}"))
        } else {
            dir.join(format!("{stem}-adjusted_{n}.{ext}"))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(CodecError::Io(err)),
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let fallback = dir.join(format!("{stem}-adjusted_{nanos}.{ext}"));
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&fallback)?;
    Ok(fallback)
}

fn same_path_guard(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| -> String {
        let canon = fs::canonicalize(p).unwrap_or_else(|_| {
            if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
                fs::canonicalize(parent)
                    .map(|cp| cp.join(name))
                    .unwrap_or_else(|_| p.to_path_buf())
            } else {
                p.to_path_buf()
            }
        });
        let s = canon.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    };
    norm(a) == norm(b)
}

/// Atomically exports a visible frame while strictly refusing to overwrite `source_path`.
pub fn save_visible_image_safe(
    frame: &DecodedFrame,
    source_path: &Path,
    dest: &Path,
    jpeg_quality: u8,
) -> Result<(), CodecError> {
    if same_path_guard(source_path, dest) {
        return Err(CodecError::DecodeFailed(
            "出于原片安全保护，禁止直接覆盖原图文件，请选择其他文件名或目录".into(),
        ));
    }
    save_visible_image_with_quality(frame, dest, jpeg_quality)
}

/// Atomically save the transformed visible frame to PNG/JPG/WebP/BMP/TIFF without touching the original file.
pub fn save_visible_image(frame: &DecodedFrame, dest: &Path) -> Result<(), CodecError> {
    save_visible_image_with_quality(frame, dest, 95)
}

/// Atomically exports a visible frame with buffered I/O and single-pass parallel channel
/// conversion (eliminating unbuffered 1-byte `WriteFile` kernel syscall storms and redundant
/// full-frame buffer clones on 45MP+ photos). Temporary files are cleaned up on failure.
pub fn save_visible_image_with_quality(
    frame: &DecodedFrame,
    dest: &Path,
    jpeg_quality: u8,
) -> Result<(), CodecError> {
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| CodecError::DecodeFailed("保存图像尺寸溢出".into()))?;
    if frame.bgra_pixels.len() != expected_len {
        return Err(CodecError::DecodeFailed("保存图像缓冲区无效".into()));
    }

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

    let tmp = dest.with_extension(format!(
        "{ext}.lumaview_tmp_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));

    let write_res: Result<(), CodecError> = (|| {
        let file = fs::File::create(&tmp)?;
        let mut writer = BufWriter::with_capacity(512 * 1024, file);
        match fmt {
            image::ImageFormat::Jpeg => {
                // Single-pass parallel BGRA -> RGB conversion (zero intermediate RGBA clone!)
                let n_px = (frame.width as usize) * (frame.height as usize);
                let mut rgb = vec![0u8; n_px * 3];
                rgb.par_chunks_mut(16_384 * 3)
                    .zip(frame.bgra_pixels.par_chunks(16_384 * 4))
                    .for_each(|(dst_chunk, src_chunk)| {
                        for (d, s) in dst_chunk
                            .as_chunks_mut::<3>()
                            .0
                            .iter_mut()
                            .zip(src_chunk.as_chunks::<4>().0.iter())
                        {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                        }
                    });
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                    &mut writer,
                    jpeg_quality.clamp(60, 100),
                );
                enc.encode(
                    &rgb,
                    frame.width,
                    frame.height,
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
            }
            image::ImageFormat::Png => {
                let rgba = bgra_to_rgba_parallel(&frame.bgra_pixels);
                let enc = PngEncoder::new_with_quality(
                    &mut writer,
                    CompressionType::Fast,
                    PngFilterType::Sub,
                );
                enc.write_image(
                    &rgba,
                    frame.width,
                    frame.height,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
            }
            other => {
                let rgba = bgra_to_rgba_parallel(&frame.bgra_pixels);
                let img = image::RgbaImage::from_raw(frame.width, frame.height, rgba)
                    .ok_or_else(|| CodecError::DecodeFailed("保存图像缓冲区无效".into()))?;
                image::DynamicImage::ImageRgba8(img)
                    .write_to(&mut writer, other)
                    .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
            }
        }
        writer.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(CodecError::Io(err));
    }
    Ok(())
}

fn bgra_to_rgba_parallel(src: &[u8]) -> Vec<u8> {
    let mut rgba = vec![0u8; src.len()];
    rgba.par_chunks_mut(65_536)
        .zip(src.par_chunks(65_536))
        .for_each(|(dst_chunk, src_chunk)| {
            for (d, s) in dst_chunk
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_chunk.as_chunks::<4>().0.iter())
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        });
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn reserve_unique_export_path_is_collision_free_under_concurrency() {
        let dir = std::env::temp_dir().join(format!(
            "lumaview_reserve_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let paths: Vec<std::path::PathBuf> = (0..8)
            .into_par_iter()
            .map(|_| reserve_unique_export_path(&dir, "DSC_0422", "jpg").unwrap())
            .collect();
        let unique: HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 8, "every concurrent export must receive a distinct path");

        let _ = fs::remove_dir_all(&dir);
    }
}
