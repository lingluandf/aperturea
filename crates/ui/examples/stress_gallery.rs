use std::path::{Path, PathBuf};
use std::time::Instant;

use lumaview_adjust::{AdjustmentParams, AutoContext, NIMA_BATCH_SIZE, RenderQuality, apply_adjustments_with_context, build_ai_master_presets, build_ai_master_presets_with_nima};
use lumaview_codec::raster::decode_display_frame;
use lumaview_codec::DecodeMode;
use lumaview_platform_win::npu_ort::{AiHardwarePreference, run_onnx_f32_with_pref};
use lumaview_ui::film_bridge::{run_drunet_denoise_frame, run_local_semantic_analysis};

fn main() {
    let models = PathBuf::from(std::env::var("APPDATA").expect("APPDATA")).join("LumaView/models");
    let cache = PathBuf::from(std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA")).join("LumaView/cache");
    let mut files = Vec::new();
    for root in [
        PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE")).join("Downloads"),
        PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE")).join("XiaomiMiMoProjects/PPT"),
    ] {
        collect_images(&root, &mut files);
    }
    files.sort_by_key(|p| std::fs::metadata(p).map(|m| std::cmp::Reverse(m.len())).unwrap_or(std::cmp::Reverse(0)));
    let limit = std::env::var("LUMAVIEW_STRESS_LIMIT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(24);
    files.truncate(limit);
    assert!(!files.is_empty(), "no real images found");

    let mut ok = 0usize;
    for path in files {
        let started = Instant::now();
        let frame = match decode_display_frame(&path, 1280, None, DecodeMode::FastPreview) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("SKIP {} decode={err}", path.display());
                continue;
            }
        };
        let masks = run_local_semantic_analysis(&frame, &models, &cache, AiHardwarePreference::Auto);
        let presets = if std::env::var_os("LUMAVIEW_STRESS_NIMA").is_some() {
            let nima_path = models.join("nima_mobilenetv2.onnx");
            build_ai_master_presets_with_nima(&frame, Some(&masks), &AutoContext::default(), |tensor| {
                run_onnx_f32_with_pref(
                    &cache,
                    "nima_b8",
                    &nima_path,
                    &[("N", NIMA_BATCH_SIZE as i64)],
                    tensor,
                    &[NIMA_BATCH_SIZE as i64, 3, 224, 224],
                    AiHardwarePreference::Auto,
                )
                .ok()
                .map(|output| output.data)
            })
        } else {
            build_ai_master_presets(&frame, Some(&masks), &AutoContext::default())
        };
        let names = presets.iter().map(|p| p.stock_id).collect::<Vec<_>>().join(",");

        let optical = AdjustmentParams {
            enabled_ai_spatial: true,
            depth_blur: 62.0,
            ..AdjustmentParams::default()
        };
        let optical_started = Instant::now();
        let optical_frame = apply_adjustments_with_context(
            &frame,
            &optical,
            RenderQuality::Preview,
            Some(&masks),
            None,
        );
        let optical_ms = optical_started.elapsed().as_millis();
        let denoise_started = Instant::now();
        let denoise = run_drunet_denoise_frame(
            &frame,
            45.0,
            &models,
            &cache,
            AiHardwarePreference::Auto,
            None,
            |_, _| {},
        );
        let denoise_ms = denoise_started.elapsed().as_millis();
        let optical_ok = optical_frame.is_ok();
        let denoise_ok = denoise.is_ok();
        if optical_ok || denoise_ok {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("sample");
            let stem = stem.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
            if stem.contains("8660") || stem.contains("莲") || ok < 3 {
                let out_dir = PathBuf::from("target/stress_gallery_outputs");
                let _ = std::fs::create_dir_all(&out_dir);
                if let Ok(out) = optical_frame.as_ref()
                    && let Err(err) = save_bgra(&out_dir.join(format!("{stem}_optical.jpg")), out)
                {
                    eprintln!("save optical failed: {err}");
                }
                if let Ok((out, _, _)) = denoise.as_ref()
                    && let Err(err) = save_bgra(&out_dir.join(format!("{stem}_denoise.jpg")), out)
                {
                    eprintln!("save denoise failed: {err}");
                }
            }
        }
        println!(
            "OK {} {}x{} scene={:?} depth={} matte={} recs=[{}] optical={}ms denoise={}ms total={}ms",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("<unnamed>"),
            frame.width,
            frame.height,
            masks.stats.theme,
            masks.depth_field.is_some(),
            masks.subject_matte.is_some(),
            names,
            if optical_ok { optical_ms.to_string() } else { "ERR".to_string() },
            if denoise_ok { denoise_ms.to_string() } else { "ERR".to_string() },
            started.elapsed().as_millis(),
        );
        ok += usize::from(optical_ok && denoise_ok && presets.len() == 3);
    }
    println!("STRESS_SUMMARY passed={ok}");
}

fn save_bgra(path: &Path, frame: &lumaview_codec::DecodedFrame) -> Result<(), image::ImageError> {
    let mut rgba = image::RgbaImage::new(frame.width, frame.height);
    for (dst, src) in rgba.pixels_mut().zip(frame.bgra_pixels.as_chunks::<4>().0.iter()) {
        *dst = image::Rgba([src[2], src[1], src[0], src[3]]);
    }
    image::DynamicImage::ImageRgba8(rgba).to_rgb8().save(path)
}

fn collect_images(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_images(&path, out);
        } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp")
        }) {
            out.push(path);
        }
    }
}
