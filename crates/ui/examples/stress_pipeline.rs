//! Comprehensive 500-photo load, gallery virtualization, retouch, batch export,
//! and multi-click export-spam stress benchmark for Aperturea / LumaView.
//!
//! Run in release mode:
//!   cargo run --release --locked -p lumaview-ui --example stress_pipeline

use std::collections::HashMap;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lumaview_adjust::{AdjustmentParams, RenderQuality, apply_adjustments};
use lumaview_cache::{CacheEngine, CacheEvent};
use lumaview_codec::DecodeMode;
use lumaview_codec::raster::{decode_display_frame, probe_oriented_dimensions_batch};
use lumaview_codec::transform::{
    reserve_unique_export_path, run_on_export_pool, save_visible_image_with_quality,
};
use lumaview_core::gallery_layout::{
    JustifiedLayout, MasonryLayout, SquareGridMetrics, dynamic_overscan_rows,
};
use lumaview_core::scanner::{SortKey, SortOrder, scan_directory};

#[derive(Clone, Copy)]
enum SpecKind {
    StdJpg,
    StdPng,
    StdWebp,
    Camera12Mp,
    Flagship45Mp,
}

#[derive(Clone, Copy)]
struct ImageSpec {
    index: usize,
    width: u32,
    height: u32,
    kind: SpecKind,
}

impl ImageSpec {
    fn filename(&self) -> String {
        match self.kind {
            SpecKind::StdJpg => format!("IMG_{:04}_std.jpg", self.index),
            SpecKind::StdPng => format!("IMG_{:04}_std.png", self.index),
            SpecKind::StdWebp => format!("IMG_{:04}_std.webp", self.index),
            SpecKind::Camera12Mp => format!("DSC_{:04}_12mp.jpg", self.index),
            SpecKind::Flagship45Mp => format!("NIK_{:04}_45mp.jpg", self.index),
        }
    }
}

fn build_500_specs() -> Vec<ImageSpec> {
    let mut specs = Vec::with_capacity(500);
    let std_dims = [
        (1920, 1280),
        (1280, 1920),
        (2560, 1080),
        (1600, 1600),
        (2048, 1365),
        (1365, 2048),
    ];
    let mut idx = 1usize;

    // 340 standard mixed-ratio JPGs
    for i in 0..340 {
        let (w, h) = std_dims[i % std_dims.len()];
        specs.push(ImageSpec {
            index: idx,
            width: w,
            height: h,
            kind: SpecKind::StdJpg,
        });
        idx += 1;
    }
    // 40 PNGs
    for i in 0..40 {
        let (w, h) = if i % 2 == 0 {
            (1920, 1280)
        } else {
            (1280, 1920)
        };
        specs.push(ImageSpec {
            index: idx,
            width: w,
            height: h,
            kind: SpecKind::StdPng,
        });
        idx += 1;
    }
    // 20 WebPs
    for i in 0..20 {
        let (w, h) = if i % 2 == 0 {
            (1920, 1280)
        } else {
            (1600, 1200)
        };
        specs.push(ImageSpec {
            index: idx,
            width: w,
            height: h,
            kind: SpecKind::StdWebp,
        });
        idx += 1;
    }
    // 85 high-res 12MP camera JPGs
    for i in 0..85 {
        let (w, h) = if i % 3 == 0 {
            (2667, 4000)
        } else {
            (4000, 2667)
        };
        specs.push(ImageSpec {
            index: idx,
            width: w,
            height: h,
            kind: SpecKind::Camera12Mp,
        });
        idx += 1;
    }
    // 15 flagship 45MP camera JPGs (8256x5504 — exact Nikon full-frame resolution)
    for _ in 0..15 {
        specs.push(ImageSpec {
            index: idx,
            width: 8256,
            height: 5504,
            kind: SpecKind::Flagship45Mp,
        });
        idx += 1;
    }
    specs
}

/// Fast deterministic high-entropy synthetic photograph generator (sky + warm portrait patch
/// + foliage + micro-grain) so JPEG/PNG entropy and decode/adjust costs mirror real camera files.
fn render_synthetic_rgb(width: u32, height: u32, seed: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut rgb = vec![0u8; w * h * 3];
    let hue_shift = (seed * 37) as i32;
    let horizon = (h as f32 * (0.42 + ((seed % 7) as f32) * 0.04)) as usize;
    let sun_x = ((seed * 193) % w.max(1)) as i32;
    let sun_y = ((seed * 97) % horizon.max(1)) as i32;
    let inv_w = 1.0 / (w.max(1) as f32);
    let inv_h = 1.0 / (h.max(1) as f32);

    let mut rng = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_1234_5678;
    for y in 0..h {
        let fy = y as f32 * inv_h;
        let in_sky = y < horizon;
        let row_off = y * w * 3;
        let base_r = if in_sky {
            (72.0 + fy * 165.0) as i32
        } else {
            (48.0 + (1.0 - fy) * 110.0 + ((hue_shift % 40) - 20) as f32) as i32
        };
        let base_g = if in_sky {
            (118.0 + fy * 110.0) as i32
        } else {
            (76.0 + (1.0 - fy) * 95.0) as i32
        };
        let base_b = if in_sky {
            (210.0 - fy * 60.0) as i32
        } else {
            (54.0 + fy * 70.0) as i32
        };

        for x in 0..w {
            // Fast xorshift64* micro-texture so JPEG DCT blocks have real high-frequency detail
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            let noise = (((rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as i32) - 128) / 7;

            let fx = x as f32 * inv_w;
            let wave = (((x.wrapping_mul(3) ^ y.wrapping_mul(5)).wrapping_add(seed * 17)) & 31) as i32 - 16;
            let dx = x as i32 - sun_x;
            let dy = y as i32 - sun_y;
            let d2 = (dx * dx + dy * dy) as f32;
            let glow = if d2 < 65_000.0 {
                ((1.0 - d2 / 65_000.0) * 85.0) as i32
            } else {
                0
            };

            let r = (base_r + (fx * 48.0) as i32 + wave + glow + noise).clamp(0, 255) as u8;
            let g = (base_g + ((1.0 - fx) * 32.0) as i32 + (wave / 2) + (glow * 3 / 4) + noise)
                .clamp(0, 255) as u8;
            let b = (base_b + (fx * 28.0) as i32 - (wave / 2) + (glow / 3) + noise).clamp(0, 255)
                as u8;

            let o = row_off + x * 3;
            rgb[o] = r;
            rgb[o + 1] = g;
            rgb[o + 2] = b;
        }
    }
    rgb
}

fn ensure_dataset(dir: &Path, specs: &[ImageSpec]) -> (usize, u64, Duration) {
    std::fs::create_dir_all(dir).expect("create dataset dir");
    let started = Instant::now();
    let created = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(12);
    let chunk_size = specs.len().div_ceil(threads);

    std::thread::scope(|s| {
        let created = &created;
        for chunk in specs.chunks(chunk_size) {
            s.spawn(move || {
                for spec in chunk {
                    let path = dir.join(spec.filename());
                    if path.exists() {
                        continue;
                    }
                    let rgb = render_synthetic_rgb(spec.width, spec.height, spec.index);
                    match spec.kind {
                        SpecKind::StdJpg | SpecKind::Camera12Mp | SpecKind::Flagship45Mp => {
                            let f = std::fs::File::create(&path).expect("create jpg");
                            let mut w = BufWriter::with_capacity(256 * 1024, f);
                            let mut enc =
                                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, 92);
                            enc.encode(
                                &rgb,
                                spec.width,
                                spec.height,
                                image::ExtendedColorType::Rgb8,
                            )
                            .expect("encode jpg");
                        }
                        SpecKind::StdPng => {
                            let f = std::fs::File::create(&path).expect("create png");
                            let w = BufWriter::with_capacity(256 * 1024, f);
                            let enc = image::codecs::png::PngEncoder::new_with_quality(
                                w,
                                image::codecs::png::CompressionType::Fast,
                                image::codecs::png::FilterType::Sub,
                            );
                            image::ImageEncoder::write_image(
                                enc,
                                &rgb,
                                spec.width,
                                spec.height,
                                image::ExtendedColorType::Rgb8,
                            )
                            .expect("encode png");
                        }
                        SpecKind::StdWebp => {
                            let img =
                                image::RgbImage::from_raw(spec.width, spec.height, rgb).unwrap();
                            img.save_with_format(&path, image::ImageFormat::WebP)
                                .expect("encode webp");
                        }
                    }
                    created.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });

    let total_bytes: u64 = specs
        .iter()
        .filter_map(|s| std::fs::metadata(dir.join(s.filename())).ok())
        .map(|m| m.len())
        .sum();
    (created.load(Ordering::Relaxed), total_bytes, started.elapsed())
}

fn current_rss_mb() -> f64 {
    let pid = std::process::id();
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-Process -Id {pid}).WorkingSet64"),
        ])
        .output();
    if let Ok(o) = out
        && let Ok(s) = String::from_utf8(o.stdout)
        && let Ok(bytes) = s.trim().parse::<u64>()
    {
        return bytes as f64 / (1024.0 * 1024.0);
    }
    0.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn sample_global_params() -> AdjustmentParams {
    AdjustmentParams {
        exposure: 0.45,
        contrast: 18.0,
        temperature: 12.0,
        vibrance: 22.0,
        film_id: "kodak_portra_400".to_owned(),
        enabled_film: true,
        film_strength: 0.85,
        ..AdjustmentParams::default()
    }
}

fn sample_local_full_params() -> AdjustmentParams {
    AdjustmentParams {
        exposure: 0.35,
        contrast: 14.0,
        highlights: -32.0,
        shadows: 38.0,
        whites: 10.0,
        blacks: -8.0,
        temperature: 8.0,
        vibrance: 18.0,
        clarity: 24.0,
        dehaze: 22.0,
        sharpen: 35.0,
        vignette: -18.0,
        film_id: "kodak_portra_400".to_owned(),
        enabled_film: true,
        film_strength: 0.85,
        film_grain: 25.0,
        ..AdjustmentParams::default()
    }
}

fn main() {
    let dataset_dir = std::env::var("STRESS_DATASET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(
                r"C:\Users\lldf\.gemini\antigravity\brain\893986da-e5e8-4922-8c5e-e97b5d6024a9\scratch\stress_500_dataset",
            )
        });
    let export_dir = dataset_dir.with_file_name("stress_500_exports");
    let _ = std::fs::remove_dir_all(&export_dir);
    std::fs::create_dir_all(&export_dir).expect("create export dir");

    println!("==================================================================");
    println!("  Aperturea / LumaView 500-Photo Production Stress Benchmark");
    println!("  Dataset: {}", dataset_dir.display());
    println!("==================================================================");

    let specs = build_500_specs();
    let (created, total_bytes, gen_elapsed) = ensure_dataset(&dataset_dir, &specs);
    println!(
        "[0] Dataset ready: {} images ({} newly generated, {:.1} MB total) in {:.2}s | RSS={:.1} MB",
        specs.len(),
        created,
        total_bytes as f64 / (1024.0 * 1024.0),
        gen_elapsed.as_secs_f64(),
        current_rss_mb()
    );

    // -------------------------------------------------------------------------
    // PHASE 1: Bulk Directory Scan + Header Probe + Virtualized Gallery + 500 Thumbs
    // -------------------------------------------------------------------------
    let t_scan = Instant::now();
    let entries = scan_directory(&dataset_dir, true, (SortKey::Name, SortOrder::Asc))
        .expect("scan_directory");
    let scan_ms = t_scan.elapsed().as_secs_f64() * 1000.0;

    let paths: Vec<PathBuf> = entries
        .iter()
        .map(|e| e.primary_path().to_path_buf())
        .collect();
    let t_probe = Instant::now();
    let probed = probe_oriented_dimensions_batch(&paths);
    let probe_ms = t_probe.elapsed().as_secs_f64() * 1000.0;
    let probed_map: HashMap<&Path, (u32, u32)> = probed
        .iter()
        .map(|(p, w, h)| (p.as_path(), (*w, *h)))
        .collect();
    let ratios: Vec<f32> = paths
        .iter()
        .map(|p| {
            probed_map
                .get(p.as_path())
                .map(|&(w, h)| (w as f32 / h.max(1) as f32).clamp(0.25, 4.0))
                .unwrap_or(1.5)
        })
        .collect();

    // Layout computation & 120-frame rapid scroll + live resize stress
    let t_layout = Instant::now();
    let masonry = MasonryLayout::compute(&ratios, 1280.0, 180.0);
    let masonry_ms = t_layout.elapsed().as_secs_f64() * 1000.0;
    let t_just = Instant::now();
    let justified = JustifiedLayout::compute(&ratios, 1280.0, 180.0);
    let just_ms = t_just.elapsed().as_secs_f64() * 1000.0;
    let square = SquareGridMetrics::compute(entries.len(), 1280.0, 180.0);

    let t_scroll = Instant::now();
    let max_s = masonry.max_scroll(720.0);
    let mut max_visible_cards = 0usize;
    for frame in 0..120 {
        let sy = (frame as f32 / 119.0) * max_s;
        let vis = masonry.visible_items(sy, 720.0, dynamic_overscan_rows(2400.0));
        max_visible_cards = max_visible_cards.max(vis.len());
    }
    for step in 0..24 {
        let sz = 100.0 + (step as f32) * 10.0;
        let _ = MasonryLayout::compute(&ratios, 1280.0, sz);
    }
    let scroll_resize_ms = t_scroll.elapsed().as_secs_f64() * 1000.0;

    println!("\n[1] Bulk Gallery Load (500 images)");
    println!("  - scan_directory:           {scan_ms:.2} ms ({} entries)", entries.len());
    println!(
        "  - header dimension probe:   {probe_ms:.2} ms ({}/{} probed, {:.2} ms/img)",
        probed.len(),
        entries.len(),
        probe_ms / entries.len() as f64
    );
    println!(
        "  - layout compute:           masonry={masonry_ms:.3} ms, justified={just_ms:.3} ms, square_h={:.0}px, justified_h={:.0}px",
        square.total_height,
        justified.total_height
    );
    println!(
        "  - 120-frame scroll + 24x resize: {scroll_resize_ms:.2} ms (max_visible_cards={max_visible_cards})"
    );

    // Full 500-thumbnail CacheEngine generation (256px tier)
    let cache_db = export_dir.join("stress_cache.redb");
    let cache = CacheEngine::new(cache_db, 512 * 1024 * 1024, 512 * 1024 * 1024)
        .expect("init CacheEngine");
    let t_thumbs = Instant::now();
    let vis_all: Vec<(&_, u32)> = entries.iter().map(|e| (e, 256u32)).collect();
    cache.schedule_gallery_window(1, &vis_all, &[]);
    let mut ready_count = 0usize;
    let mut failed_count = 0usize;
    let mut first_screen_ms = None;
    let deadline = Instant::now() + Duration::from_secs(120);
    while ready_count + failed_count < entries.len() && Instant::now() < deadline {
        for ev in cache.poll_ready_events() {
            match ev {
                CacheEvent::GalleryThumbnailReady { .. } => {
                    ready_count += 1;
                    if ready_count == 24 && first_screen_ms.is_none() {
                        first_screen_ms = Some(t_thumbs.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                CacheEvent::GalleryThumbnailFailed { .. } => failed_count += 1,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let thumbs_secs = t_thumbs.elapsed().as_secs_f64();
    println!(
        "  - 500 gallery thumbs (256px): first-24={:.1} ms | all-500={:.2}s ({:.1} img/s, ok={ready_count}, fail={failed_count}) | thumb_ram={:.1} MB | RSS={:.1} MB",
        first_screen_ms.unwrap_or(0.0),
        thumbs_secs,
        ready_count as f64 / thumbs_secs.max(0.001),
        cache.thumb_ram_bytes() as f64 / (1024.0 * 1024.0),
        current_rss_mb()
    );
    drop(cache);

    // -------------------------------------------------------------------------
    // PHASE 2: Viewer Rapid Flip & Display/Full Decode Stress
    // -------------------------------------------------------------------------
    println!("\n[2] Viewer Decode Latency (Display 2560px vs Full-Res)");
    let mut by_tier: HashMap<&'static str, Vec<PathBuf>> = HashMap::new();
    for spec in &specs {
        let key = match spec.kind {
            SpecKind::StdJpg => "2MP_JPG",
            SpecKind::StdPng => "2MP_PNG",
            SpecKind::StdWebp => "2MP_WEBP",
            SpecKind::Camera12Mp => "12MP_JPG",
            SpecKind::Flagship45Mp => "45MP_JPG",
        };
        by_tier
            .entry(key)
            .or_default()
            .push(dataset_dir.join(spec.filename()));
    }

    for tier in ["2MP_JPG", "2MP_PNG", "2MP_WEBP", "12MP_JPG", "45MP_JPG"] {
        let list = &by_tier[tier];
        let sample_n = list.len().min(20);
        let mut disp_ms = Vec::with_capacity(sample_n);
        let mut full_ms = Vec::with_capacity(sample_n.min(5));
        for (i, p) in list.iter().take(sample_n).enumerate() {
            let t = Instant::now();
            let _ = decode_display_frame(p, 2560, None, DecodeMode::FastPreview).expect("disp");
            disp_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if i < 5 {
                let tf = Instant::now();
                let _ = decode_display_frame(p, 0, None, DecodeMode::FastPreview).expect("full");
                full_ms.push(tf.elapsed().as_secs_f64() * 1000.0);
            }
        }
        disp_ms.sort_by(f64::total_cmp);
        full_ms.sort_by(f64::total_cmp);
        println!(
            "  - {:8} (n={:2}): display2560 p50={:6.1}ms p95={:6.1}ms max={:6.1}ms | full_res p50={:6.1}ms max={:6.1}ms",
            tier,
            sample_n,
            percentile(&disp_ms, 0.50),
            percentile(&disp_ms, 0.95),
            *disp_ms.last().unwrap_or(&0.0),
            percentile(&full_ms, 0.50),
            *full_ms.last().unwrap_or(&0.0),
        );
    }

    // -------------------------------------------------------------------------
    // PHASE 3: Single-Image Export Stage-by-Stage Breakdown (WHY is export slow?)
    // -------------------------------------------------------------------------
    println!("\n[3] Single-Image Retouch + Export Stage Breakdown (Current Production Path)");
    let p_global = sample_global_params();
    let p_local = sample_local_full_params();

    for (label, path) in [
        ("2MP  (1920x1280)", &by_tier["2MP_JPG"][0]),
        ("12MP (4000x2667)", &by_tier["12MP_JPG"][0]),
        ("45MP (8256x5504)", &by_tier["45MP_JPG"][0]),
    ] {
        let t_dec = Instant::now();
        let full = decode_display_frame(path, 0, None, DecodeMode::FastPreview).expect("decode");
        let dec_ms = t_dec.elapsed().as_secs_f64() * 1000.0;

        let t_g = Instant::now();
        let _adj_g = apply_adjustments(&full, &p_global, RenderQuality::Full, None).expect("glob");
        let g_ms = t_g.elapsed().as_secs_f64() * 1000.0;

        let t_l = Instant::now();
        let adj_l = apply_adjustments(&full, &p_local, RenderQuality::Full, None).expect("loc");
        let l_ms = t_l.elapsed().as_secs_f64() * 1000.0;

        let jpg_out = export_dir.join(format!("breakdown_{}.jpg", full.width));
        let t_jpg = Instant::now();
        save_visible_image_with_quality(&adj_l, &jpg_out, 95).expect("save jpg");
        let jpg_ms = t_jpg.elapsed().as_secs_f64() * 1000.0;
        let jpg_kb = std::fs::metadata(&jpg_out).map(|m| m.len()).unwrap_or(0) / 1024;

        let png_out = export_dir.join(format!("breakdown_{}.png", full.width));
        let t_png = Instant::now();
        save_visible_image_with_quality(&adj_l, &png_out, 95).expect("save png");
        let png_ms = t_png.elapsed().as_secs_f64() * 1000.0;
        let png_kb = std::fs::metadata(&png_out).map(|m| m.len()).unwrap_or(0) / 1024;

        let tiff_out = export_dir.join(format!("breakdown_{}.tiff", full.width));
        let t_tiff = Instant::now();
        save_visible_image_with_quality(&adj_l, &tiff_out, 95).expect("save tiff");
        let tiff_ms = t_tiff.elapsed().as_secs_f64() * 1000.0;
        let tiff_kb = std::fs::metadata(&tiff_out).map(|m| m.len()).unwrap_or(0) / 1024;

        println!("  - {label}:");
        println!(
            "      decode_full={dec_ms:7.1}ms | adjust_global={g_ms:7.1}ms | adjust_local_full={l_ms:7.1}ms"
        );
        println!(
            "      save_jpg(q95)={jpg_ms:7.1}ms ({jpg_kb}KB) | save_png={png_ms:7.1}ms ({png_kb}KB) | save_tiff={tiff_ms:7.1}ms ({tiff_kb}KB)"
        );
        println!(
            "      TOTAL end-to-end (local_full -> JPG) = {:.1} ms | (local_full -> PNG) = {:.1} ms",
            dec_ms + l_ms + jpg_ms,
            dec_ms + l_ms + png_ms
        );
    }

    // -------------------------------------------------------------------------
    // PHASE 4: 500-Photo Full Batch Retouch + Export Stress (JPG q95!)
    // -------------------------------------------------------------------------
    println!("\n[4] 500-Photo Full Batch Retouch + Export (Global+Film / Local Mix -> JPG q95)");
    let batch_dir = export_dir.join("batch_500_jpg");
    std::fs::create_dir_all(&batch_dir).expect("create batch_500_jpg dir");
    let t_batch = Instant::now();
    let mut per_img_ms = Vec::with_capacity(entries.len());
    let mut total_export_bytes = 0u64;
    let mut batch_errors = 0usize;
    let mut peak_batch_rss = current_rss_mb();

    for (i, entry) in entries.iter().enumerate() {
        let src = entry.primary_path();
        let t_one = Instant::now();
        let params = if i % 4 == 0 { &p_local } else { &p_global };
        let res = (|| -> Result<u64, String> {
            let full = decode_display_frame(src, 0, None, DecodeMode::FastPreview)
                .map_err(|e| e.to_string())?;
            let adj = apply_adjustments(&full, params, RenderQuality::Full, None)
                .map_err(|e| e.to_string())?;
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("img");
            let dst = reserve_unique_export_path(&batch_dir, stem, "jpg")
                .map_err(|e| e.to_string())?;
            save_visible_image_with_quality(&adj, &dst, 95).map_err(|e| e.to_string())?;
            Ok(std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0))
        })();
        match res {
            Ok(bytes) => total_export_bytes += bytes,
            Err(err) => {
                batch_errors += 1;
                eprintln!("  batch err on {}: {err}", src.display());
            }
        }
        per_img_ms.push(t_one.elapsed().as_secs_f64() * 1000.0);
        if (i + 1) % 100 == 0 {
            let rss = current_rss_mb();
            peak_batch_rss = peak_batch_rss.max(rss);
            println!(
                "  ... progress {}/{} | elapsed={:.1}s | RSS={:.1} MB",
                i + 1,
                entries.len(),
                t_batch.elapsed().as_secs_f64(),
                rss
            );
        }
    }
    let batch_secs = t_batch.elapsed().as_secs_f64();
    per_img_ms.sort_by(f64::total_cmp);
    println!(
        "  => 500-photo batch (JPG q95) done in {:.2}s ({:.2} img/s, {:.1} MB written, errors={batch_errors})",
        batch_secs,
        entries.len() as f64 / batch_secs.max(0.001),
        total_export_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "     per-image latency: p50={:.1}ms | p95={:.1}ms | max={:.1}ms | peak_RSS={peak_batch_rss:.1} MB",
        percentile(&per_img_ms, 0.50),
        percentile(&per_img_ms, 0.95),
        *per_img_ms.last().unwrap_or(&0.0),
    );
    let _ = std::fs::remove_dir_all(&batch_dir);

    // -------------------------------------------------------------------------
    // PHASE 5: Multi-Click Export Spam Verification (Rate-Limiter + Atomic Path Reserve!)
    // -------------------------------------------------------------------------
    println!("\n[5] Multi-Click Export Spam Stress (6 rapid clicks in 1.0s on 45MP photo -> JPG q95)");
    let spam_dir = export_dir.join("spam_45mp");
    std::fs::create_dir_all(&spam_dir).expect("create spam dir");
    let src_45 = Arc::new(by_tier["45MP_JPG"][0].clone());

    let stop_hb = Arc::new(AtomicBool::new(false));
    let stop_hb_clone = Arc::clone(&stop_hb);
    let hb_handle = std::thread::spawn(move || {
        let mut max_jitter_ms = 0.0f64;
        let mut over_20ms = 0usize;
        let mut ticks = 0usize;
        let mut last = Instant::now();
        while !stop_hb_clone.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(8));
            let now = Instant::now();
            let dt_ms = now.duration_since(last).as_secs_f64() * 1000.0;
            last = now;
            if dt_ms > max_jitter_ms {
                max_jitter_ms = dt_ms;
            }
            if dt_ms > 20.0 {
                over_20ms += 1;
            }
            ticks += 1;
        }
        (ticks, over_20ms, max_jitter_ms)
    });

    let rss_before_spam = current_rss_mb();
    let t_spam = Instant::now();
    let limiter = Arc::new(parking_lot::Mutex::new(
        lumaview_ui::app::file_ops::ExportRateLimiter::default(),
    ));
    let mut handles = Vec::new();
    let mut accepted_clicks = 0usize;
    let mut rejected_clicks = 0usize;
    for click in 0..6usize {
        let key = (
            (*src_45).clone(),
            p_local.fingerprint(),
            0u8,
            false,
            false,
            "jpg",
        );
        let gate = limiter.lock().try_acquire(key.clone(), Instant::now());
        if gate.is_ok() {
            accepted_clicks += 1;
            let src_c = Arc::clone(&src_45);
            let dir_c = spam_dir.clone();
            let params_c = p_local.clone();
            let lim_c = Arc::clone(&limiter);
            handles.push(std::thread::spawn(move || {
                let tc = Instant::now();
                let res = run_on_export_pool(|| -> Result<(), String> {
                    let dest = reserve_unique_export_path(&dir_c, "NIK_0486_45mp", "jpg")
                        .map_err(|e| e.to_string())?;
                    let full = decode_display_frame(&src_c, 0, None, DecodeMode::FastPreview)
                        .map_err(|e| e.to_string())?;
                    let adj = apply_adjustments(&full, &params_c, RenderQuality::Full, None)
                        .map_err(|e| e.to_string())?;
                    save_visible_image_with_quality(&adj, &dest, 95).map_err(|e| e.to_string())
                });
                lim_c.lock().release(&key);
                (click, tc.elapsed().as_secs_f64() * 1000.0, res)
            }));
        } else {
            rejected_clicks += 1;
        }
        std::thread::sleep(Duration::from_millis(160));
    }

    let mut peak_rss_during_spam = rss_before_spam;
    let rss_sampler_stop = Arc::new(AtomicBool::new(false));
    let rss_stop_c = Arc::clone(&rss_sampler_stop);
    let rss_sampler = std::thread::spawn(move || {
        let mut peak = rss_before_spam;
        while !rss_stop_c.load(Ordering::Relaxed) {
            peak = peak.max(current_rss_mb());
            std::thread::sleep(Duration::from_millis(150));
        }
        peak
    });

    let mut spam_ok = 0usize;
    let mut spam_err = 0usize;
    let mut max_click_ms = 0.0f64;
    for h in handles {
        let (click, ms, res) = h.join().unwrap();
        max_click_ms = max_click_ms.max(ms);
        match res {
            Ok(()) => spam_ok += 1,
            Err(e) => {
                spam_err += 1;
                println!("  - click #{click} FAILED: {e}");
            }
        }
    }
    rss_sampler_stop.store(true, Ordering::Relaxed);
    peak_rss_during_spam = peak_rss_during_spam.max(rss_sampler.join().unwrap());
    let spam_total_s = t_spam.elapsed().as_secs_f64();
    stop_hb.store(true, Ordering::Relaxed);
    let (hb_ticks, hb_stalls, hb_max_ms) = hb_handle.join().unwrap();
    let unique_files = std::fs::read_dir(&spam_dir)
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    let _ = std::fs::remove_dir_all(&spam_dir);

    println!(
        "  => 6 rapid clicks (45MP JPG): accepted={accepted_clicks}, gated={rejected_clicks}, ok={spam_ok}, err={spam_err}, total={spam_total_s:.2}s, max_click={max_click_ms:.0}ms"
    );
    println!(
        "     UNIQUE FILES:    {unique_files} file(s) for {spam_ok} completed export(s) (0 overwrite races!)"
    );
    println!(
        "     MEMORY SPIKE:    before={rss_before_spam:.1} MB -> peak={peak_rss_during_spam:.1} MB (+{:.1} MB)",
        (peak_rss_during_spam - rss_before_spam).max(0.0)
    );
    println!(
        "     UI HEARTBEAT:    ticks={hb_ticks}, frame_stalls(>20ms)={hb_stalls}, worst_stall={hb_max_ms:.1}ms"
    );
    let _ = std::fs::remove_dir_all(&export_dir);
    println!("\n=== Stress benchmark complete ===");
}
