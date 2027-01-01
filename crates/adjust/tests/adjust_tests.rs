use std::sync::Arc;

use lumaview_adjust::{
    AdjustError, AdjustmentFingerprint, AdjustmentParams, AutoContext, CancelToken, ColorLut3D,
    PARAMS_VERSION, RenderQuality, SceneClass, apply_adjustments, auto_adjust, estimate_auto_wb,
    estimate_haze_score,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};

fn make_frame(width: u32, height: u32, fill: impl Fn(u32, u32) -> [u8; 4]) -> DecodedFrame {
    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let [r, g, b, a] = fill(x, y);
            let idx = ((y * width + x) as usize) * 4;
            bgra[idx] = b;
            bgra[idx + 1] = g;
            bgra[idx + 2] = r;
            bgra[idx + 3] = a;
        }
    }
    DecodedFrame {
        width,
        height,
        orig_width: width * 2,
        orig_height: height * 2,
        bgra_pixels: Arc::new(bgra),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    }
}

fn mean_rgb(frame: &DecodedFrame, x0: u32, y0: u32, x1: u32, y1: u32) -> [f32; 3] {
    let mut sum = [0.0f64; 3];
    let mut n = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * frame.width + x) as usize) * 4;
            sum[0] += frame.bgra_pixels[idx + 2] as f64;
            sum[1] += frame.bgra_pixels[idx + 1] as f64;
            sum[2] += frame.bgra_pixels[idx] as f64;
            n += 1;
        }
    }
    let inv = 1.0 / (n.max(1) as f64);
    [(sum[0] * inv) as f32, (sum[1] * inv) as f32, (sum[2] * inv) as f32]
}

fn luma_std(frame: &DecodedFrame, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let mut vals = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * frame.width + x) as usize) * 4;
            let b = frame.bgra_pixels[idx] as f32;
            let g = frame.bgra_pixels[idx + 1] as f32;
            let r = frame.bgra_pixels[idx + 2] as f32;
            vals.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
        }
    }
    let mean = vals.iter().sum::<f32>() / vals.len().max(1) as f32;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len().max(1) as f32;
    var.sqrt()
}

fn colorchecker_like_frame(w: u32, h: u32, illuminant: [f32; 3]) -> DecodedFrame {
    // 4x3 grid of varied surface reflectances including 3 neutral gray patches
    const PATCHES: [[f32; 3]; 12] = [
        [0.45, 0.30, 0.25], // brown
        [0.75, 0.58, 0.50], // skin
        [0.35, 0.48, 0.62], // sky blue
        [0.34, 0.43, 0.26], // foliage
        [0.52, 0.50, 0.69], // lavender
        [0.42, 0.72, 0.66], // cyan-green
        [0.82, 0.48, 0.18], // orange
        [0.28, 0.36, 0.66], // blue
        [0.74, 0.32, 0.38], // red
        [0.25, 0.25, 0.25], // dark neutral gray
        [0.52, 0.52, 0.52], // mid neutral gray
        [0.80, 0.80, 0.80], // bright neutral gray
    ];
    make_frame(w, h, |x, y| {
        let col = ((x * 4) / w).min(3) as usize;
        let row = ((y * 3) / h).min(2) as usize;
        let p = PATCHES[row * 4 + col];
        let edge_tex = if (x % 16) < 8 { 0.96 } else { 1.04 };
        let to_srgb = |lin: f32| -> u8 {
            let v = lin.clamp(0.0, 1.0);
            let s = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            (s * 255.0).round().clamp(0.0, 255.0) as u8
        };
        [
            to_srgb(p[0] * illuminant[0] * edge_tex),
            to_srgb(p[1] * illuminant[1] * edge_tex),
            to_srgb(p[2] * illuminant[2] * edge_tex),
            255,
        ]
    })
}

#[test]
fn default_params_are_identity_and_zero_fingerprint() {
    let p = AdjustmentParams::default();
    assert_eq!(p.version, PARAMS_VERSION);
    assert!(p.is_identity());
    assert!(!p.has_global_ops());
    assert!(!p.has_local_ops());
    assert_eq!(p.fingerprint(), AdjustmentFingerprint::IDENTITY);
    assert!(p.fingerprint().is_identity());
}

#[test]
fn negative_zero_nan_and_out_of_range_normalize_deterministically() {
    let a = AdjustmentParams {
        exposure: -0.0,
        temperature: f32::NAN,
        dehaze: -0.0,
        ..Default::default()
    };
    assert!(a.is_identity());
    assert_eq!(a.fingerprint(), AdjustmentFingerprint::IDENTITY);

    let clamped = AdjustmentParams {
        version: 1,
        temperature: 999.0,
        tint: -999.0,
        exposure: 10.0,
        contrast: -500.0,
        highlights: 200.0,
        shadows: -200.0,
        whites: 150.0,
        blacks: -150.0,
        clarity: 300.0,
        dehaze: -300.0,
        vibrance: 400.0,
        saturation: -400.0,
        local_tone_fusion: 3.5,
        sharpen: 500.0,
        vignette: -500.0,
        ..Default::default()
    }
    .clamped();
    assert_eq!(clamped.temperature, 100.0);
    assert_eq!(clamped.tint, -100.0);
    assert_eq!(clamped.exposure, 4.0);
    assert_eq!(clamped.contrast, -100.0);
    assert_eq!(clamped.local_tone_fusion, 1.0);
    assert_eq!(clamped.sharpen, 100.0);
    assert_eq!(clamped.vignette, -100.0);
}

#[test]
fn json_roundtrip_and_partial_deserialization() {
    let p: AdjustmentParams = serde_json::from_str(r#"{"exposure": 1.25, "dehaze": 42.0}"#)
        .expect("partial JSON must deserialize");
    assert_eq!(p.version, PARAMS_VERSION);
    assert!((p.exposure - 1.25).abs() < 1e-6);
    assert!((p.dehaze - 42.0).abs() < 1e-6);
    assert_eq!(p.temperature, 0.0);
    assert!(p.has_global_ops());
    assert!(p.has_local_ops());

    let encoded = serde_json::to_string(&p).unwrap();
    let decoded: AdjustmentParams = serde_json::from_str(&encoded).unwrap();
    assert_eq!(p.fingerprint(), decoded.fingerprint());
}

#[test]
fn fingerprint_changes_for_every_slider() {
    let mut fps = std::collections::HashSet::new();
    let mut check = |mutate: fn(&mut AdjustmentParams)| {
        let mut p = AdjustmentParams::default();
        mutate(&mut p);
        let fp = p.fingerprint();
        assert!(!fp.is_identity());
        assert!(fps.insert(fp), "duplicate fingerprint");
    };
    check(|p| p.temperature = 10.0);
    check(|p| p.tint = 10.0);
    check(|p| p.exposure = 0.5);
    check(|p| p.contrast = 10.0);
    check(|p| p.highlights = 10.0);
    check(|p| p.shadows = 10.0);
    check(|p| p.whites = 10.0);
    check(|p| p.blacks = 10.0);
    check(|p| p.clarity = 10.0);
    check(|p| p.dehaze = 10.0);
    check(|p| p.vibrance = 10.0);
    check(|p| p.saturation = 10.0);
    check(|p| p.local_tone_fusion = 0.4);
    assert_eq!(fps.len(), 13);
}

#[test]
fn identity_params_short_circuit_zero_copy() {
    let frame = make_frame(64, 64, |x, y| [(x * 3) as u8, (y * 3) as u8, 128, 200]);
    let out = apply_adjustments(
        &frame,
        &AdjustmentParams::default(),
        RenderQuality::Preview,
        None,
    )
    .expect("identity must succeed");
    assert!(Arc::ptr_eq(&frame.bgra_pixels, &out.bgra_pixels));
}

#[test]
fn invalid_frame_and_cancellation_errors() {
    let params = AdjustmentParams {
        exposure: 1.0,
        ..Default::default()
    };

    let zero_frame = DecodedFrame {
        width: 0,
        height: 10,
        orig_width: 0,
        orig_height: 10,
        bgra_pixels: Arc::new(Vec::new()),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    assert!(matches!(
        apply_adjustments(&zero_frame, &params, RenderQuality::Preview, None),
        Err(AdjustError::InvalidFrame(_))
    ));

    let bad_len = DecodedFrame {
        width: 16,
        height: 16,
        orig_width: 16,
        orig_height: 16,
        bgra_pixels: Arc::new(vec![0u8; 10]),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    assert!(matches!(
        apply_adjustments(&bad_len, &params, RenderQuality::Full, None),
        Err(AdjustError::InvalidFrame(_))
    ));

    let valid = make_frame(64, 64, |_, _| [120, 120, 120, 255]);
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(
        apply_adjustments(&valid, &params, RenderQuality::Preview, Some(&token)),
        Err(AdjustError::Cancelled)
    ));
}

#[test]
fn alpha_channel_and_metadata_preserved_across_all_stages() {
    let frame = make_frame(96, 96, |x, y| {
        let a = ((x * 7 + y * 13) % 256) as u8;
        [
            ((x * 2) % 220 + 20) as u8,
            ((y * 2) % 220 + 20) as u8,
            130,
            a,
        ]
    });
    let params = AdjustmentParams {
        temperature: 25.0,
        tint: -15.0,
        exposure: 0.6,
        contrast: 20.0,
        highlights: -35.0,
        shadows: 40.0,
        whites: 15.0,
        blacks: -10.0,
        clarity: 35.0,
        dehaze: 30.0,
        vibrance: 25.0,
        saturation: 10.0,
        local_tone_fusion: 0.4,
        ..AdjustmentParams::default()
    };
    let out = apply_adjustments(&frame, &params, RenderQuality::Preview, None).unwrap();
    assert_eq!(out.width, frame.width);
    assert_eq!(out.height, frame.height);
    assert_eq!(out.orig_width, frame.orig_width);
    assert_eq!(out.orig_height, frame.orig_height);
    assert_eq!(out.source, frame.source);
    assert_eq!(out.color_space, frame.color_space);
    for (src, dst) in frame
        .bgra_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.bgra_pixels.as_chunks::<4>().0.iter())
    {
        assert_eq!(src[3], dst[3], "alpha must remain untouched");
    }
}

#[test]
fn exposure_temperature_tint_and_contrast_behave_physically() {
    let gray = make_frame(32, 32, |_, _| [118, 118, 118, 255]); // ~18% linear gray

    let up = apply_adjustments(
        &gray,
        &AdjustmentParams {
            exposure: 1.5,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let down = apply_adjustments(
        &gray,
        &AdjustmentParams {
            exposure: -1.5,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    assert!(mean_rgb(&up, 0, 0, 32, 32)[1] > 170.0);
    assert!(mean_rgb(&down, 0, 0, 32, 32)[1] < 75.0);

    let warm = apply_adjustments(
        &gray,
        &AdjustmentParams {
            temperature: 65.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let w_rgb = mean_rgb(&warm, 0, 0, 32, 32);
    assert!(w_rgb[0] > w_rgb[2] + 20.0, "warm should raise R over B: {w_rgb:?}");

    let cool = apply_adjustments(
        &gray,
        &AdjustmentParams {
            temperature: -65.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let c_rgb = mean_rgb(&cool, 0, 0, 32, 32);
    assert!(c_rgb[2] > c_rgb[0] + 20.0, "cool should raise B over R: {c_rgb:?}");

    let magenta = apply_adjustments(
        &gray,
        &AdjustmentParams {
            tint: 65.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let m_rgb = mean_rgb(&magenta, 0, 0, 32, 32);
    assert!(
        0.5 * (m_rgb[0] + m_rgb[2]) > m_rgb[1] + 15.0,
        "positive tint should push magenta: {m_rgb:?}"
    );

    let split = make_frame(64, 32, |x, _| {
        if x < 20 {
            [60, 60, 60, 255]
        } else if x < 44 {
            [118, 118, 118, 255]
        } else {
            [195, 195, 195, 255]
        }
    });
    let contrasted = apply_adjustments(
        &split,
        &AdjustmentParams {
            contrast: 60.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let dark = mean_rgb(&contrasted, 2, 0, 18, 32)[1];
    let mid = mean_rgb(&contrasted, 24, 0, 40, 32)[1];
    let bright = mean_rgb(&contrasted, 48, 0, 62, 32)[1];
    assert!(dark < 55.0, "contrast should deepen darks: {dark}");
    assert!((mid - 118.0).abs() < 12.0, "contrast should pivot near 18% gray: {mid}");
    assert!(bright > 205.0, "contrast should lift brights: {bright}");
}

#[test]
fn vibrance_protects_skin_tones_more_than_saturation() {
    // Left half: warm skin tone; Right half: muted sky blue
    let frame = make_frame(64, 32, |x, _| {
        if x < 32 {
            [212, 160, 130, 255]
        } else {
            [110, 130, 165, 255]
        }
    });
    let vib = apply_adjustments(
        &frame,
        &AdjustmentParams {
            vibrance: 80.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let sat = apply_adjustments(
        &frame,
        &AdjustmentParams {
            saturation: 80.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();

    let chroma = |rgb: [f32; 3]| rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2]);
    let base_skin = chroma(mean_rgb(&frame, 4, 4, 28, 28));
    let vib_skin = chroma(mean_rgb(&vib, 4, 4, 28, 28));
    let sat_skin = chroma(mean_rgb(&sat, 4, 4, 28, 28));

    let base_blue = chroma(mean_rgb(&frame, 36, 4, 60, 28));
    let vib_blue = chroma(mean_rgb(&vib, 36, 4, 60, 28));

    assert!(
        vib_blue > base_blue + 12.0,
        "vibrance should boost muted blue: base={base_blue}, vib={vib_blue}"
    );
    assert!(
        (vib_skin - base_skin) < (sat_skin - base_skin) * 0.75,
        "vibrance must protect skin more than saturation: vib_delta={}, sat_delta={}",
        vib_skin - base_skin,
        sat_skin - base_skin
    );
}

#[test]
fn lut_preview_closely_matches_full_quality_for_global_ops() {
    let frame = colorchecker_like_frame(128, 96, [1.0, 1.0, 1.0]);
    let params = AdjustmentParams {
        temperature: 22.0,
        tint: -12.0,
        exposure: 0.45,
        contrast: 25.0,
        whites: 18.0,
        blacks: -14.0,
        vibrance: 30.0,
        saturation: -10.0,
        ..Default::default()
    };
    let preview = apply_adjustments(&frame, &params, RenderQuality::Preview, None).unwrap();
    let full = apply_adjustments(&frame, &params, RenderQuality::Full, None).unwrap();

    let mut sum_diff = 0u64;
    let mut max_diff = 0u8;
    for (p, f) in preview
        .bgra_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(full.bgra_pixels.as_chunks::<4>().0.iter())
    {
        for c in 0..3 {
            let d = p[c].abs_diff(f[c]);
            sum_diff += d as u64;
            max_diff = max_diff.max(d);
        }
    }
    let mean_diff = sum_diff as f32 / ((frame.width * frame.height * 3) as f32);
    assert!(mean_diff < 1.5, "mean LUT vs Full error too high: {mean_diff}");
    assert!(max_diff <= 6, "max LUT vs Full error too high: {max_diff}");

    // Also confirm direct ColorLut3D API works identically
    let lut = ColorLut3D::build_global(&params);
    let mut direct = vec![0u8; frame.bgra_pixels.len()];
    lut.apply_bgra_parallel(&frame.bgra_pixels, &mut direct, None)
        .unwrap();
    assert_eq!(direct, *preview.bgra_pixels);
}

#[test]
fn shadows_and_highlights_target_respective_regions() {
    let frame = make_frame(128, 96, |x, y| {
        let tex = if ((x + y) % 8) < 4 { 4 } else { 0 };
        if x < 64 {
            [35 + tex, 38 + tex, 42 + tex, 255]
        } else {
            [220 + tex, 224 + tex, 228 + tex, 255]
        }
    });

    let lifted = apply_adjustments(
        &frame,
        &AdjustmentParams {
            shadows: 80.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let orig_dark = mean_rgb(&frame, 8, 8, 56, 88)[1];
    let lift_dark = mean_rgb(&lifted, 8, 8, 56, 88)[1];
    let orig_bright = mean_rgb(&frame, 72, 8, 120, 88)[1];
    let lift_bright = mean_rgb(&lifted, 72, 8, 120, 88)[1];
    assert!(lift_dark > orig_dark + 25.0, "shadows should lift dark half");
    assert!(
        (lift_bright - orig_bright).abs() < 12.0,
        "shadows should barely move bright half: {orig_bright} -> {lift_bright}"
    );

    let recovered = apply_adjustments(
        &frame,
        &AdjustmentParams {
            highlights: -80.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let rec_bright = mean_rgb(&recovered, 72, 8, 120, 88)[1];
    let rec_dark = mean_rgb(&recovered, 8, 8, 56, 88)[1];
    assert!(rec_bright < orig_bright - 25.0, "highlights should pull down bright half");
    assert!(
        (rec_dark - orig_dark).abs() < 12.0,
        "highlights should barely move dark half: {orig_dark} -> {rec_dark}"
    );
}

#[test]
fn clarity_controls_midtone_local_contrast() {
    let frame = make_frame(128, 128, |x, y| {
        let wave = (((x as f32 * 0.35).sin() * (y as f32 * 0.35).cos()) * 20.0) as i32;
        let v = (128 + wave).clamp(0, 255) as u8;
        [v, v, v, 255]
    });
    let base_std = luma_std(&frame, 16, 16, 112, 112);

    let crisp = apply_adjustments(
        &frame,
        &AdjustmentParams {
            clarity: 75.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let soft = apply_adjustments(
        &frame,
        &AdjustmentParams {
            clarity: -75.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    assert!(luma_std(&crisp, 16, 16, 112, 112) > base_std * 1.2);
    assert!(luma_std(&soft, 16, 16, 112, 112) < base_std * 0.85);
}

#[test]
fn dehaze_restores_hazy_foreground_and_protects_sky() {
    // Top third: smooth pale sky; Bottom two-thirds: textured mountains veiled in haze (t = 0.45, A = 232)
    let hazy = make_frame(160, 120, |x, y| {
        if y < 40 {
            let sky_g = (224u32.saturating_sub(y / 4)) as u8;
            [218, sky_g, 240, 255]
        } else {
            let pattern = if ((x / 8) + (y / 8)) % 2 == 0 { 45.0 } else { 140.0 };
            let t = 0.45f32;
            let a = 232.0f32;
            let r = (pattern * 0.85 * t + a * (1.0 - t)).round() as u8;
            let g = (pattern * 1.00 * t + a * (1.0 - t)).round() as u8;
            let b = (pattern * 0.78 * t + a * (1.0 - t)).round() as u8;
            [r, g, b, 255]
        }
    });

    let haze_score = estimate_haze_score(&hazy).unwrap();
    assert!(haze_score > 0.35, "expected high haze score, got {haze_score}");

    let dehazed = apply_adjustments(
        &hazy,
        &AdjustmentParams {
            dehaze: 75.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();

    let fg_std_before = luma_std(&hazy, 12, 48, 148, 112);
    let fg_std_after = luma_std(&dehazed, 12, 48, 148, 112);
    assert!(
        fg_std_after > fg_std_before * 1.25,
        "dehaze should increase hazy foreground contrast: {fg_std_before} -> {fg_std_after}"
    );

    let sky_after = mean_rgb(&dehazed, 12, 6, 148, 32);
    let sky_luma = 0.2126 * sky_after[0] + 0.7152 * sky_after[1] + 0.0722 * sky_after[2];
    assert!(
        sky_luma > 165.0,
        "sky protection failed: sky collapsed too dark ({sky_luma}, {sky_after:?})"
    );
    assert!(
        luma_std(&dehazed, 12, 6, 148, 32) < 20.0,
        "sky must remain smooth after dehaze"
    );

    // Negative dehaze adds atmospheric haze (reduces contrast)
    let hazier = apply_adjustments(
        &hazy,
        &AdjustmentParams {
            dehaze: -60.0,
            ..Default::default()
        },
        RenderQuality::Preview,
        None,
    )
    .unwrap();
    assert!(luma_std(&hazier, 12, 48, 148, 112) < fg_std_before * 0.9);
}

#[test]
fn local_tone_fusion_recovers_backlit_scene() {
    let backlit = make_frame(160, 120, |x, y| {
        let in_center = x > 45 && x < 115 && y > 35 && y < 105;
        if in_center {
            let detail = if ((x / 6) + (y / 6)) % 2 == 0 { 22 } else { 42 };
            [detail, detail + 2, detail + 4, 255]
        } else {
            let cloud = if ((x / 10) + (y / 10)) % 2 == 0 { 225 } else { 248 };
            [cloud, cloud, 252, 255]
        }
    });

    let fused = apply_adjustments(
        &backlit,
        &AdjustmentParams {
            local_tone_fusion: 0.75,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let center_before = mean_rgb(&backlit, 52, 42, 108, 98)[1];
    let center_after = mean_rgb(&fused, 52, 42, 108, 98)[1];
    let bg_std_after = luma_std(&fused, 8, 8, 38, 110);
    assert!(
        center_after > center_before + 15.0,
        "fusion should lift backlit subject: {center_before} -> {center_after}"
    );
    assert!(
        bg_std_after > 4.0,
        "fusion should retain bright background texture instead of clipping flat: {bg_std_after}"
    );
}

#[test]
fn auto_wb_neutralizes_warm_and_cool_casts() {
    let warm_scene = colorchecker_like_frame(160, 120, [1.35, 1.0, 0.62]);
    let est_warm = estimate_auto_wb(&warm_scene, &AutoContext::default()).unwrap();
    assert!(
        est_warm.temperature < -15.0,
        "warm cast should yield negative temperature, got {}",
        est_warm.temperature
    );

    let corrected_warm = apply_adjustments(
        &warm_scene,
        &AdjustmentParams {
            temperature: est_warm.temperature,
            tint: est_warm.tint,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    // Neutral mid-gray patch is row=2, col=2 => x in [80..120], y in [80..120]
    let before = mean_rgb(&warm_scene, 88, 88, 112, 112);
    let after = mean_rgb(&corrected_warm, 88, 88, 112, 112);
    let err_before = (before[0] - before[2]).abs();
    let err_after = (after[0] - after[2]).abs();
    assert!(
        err_after < err_before * 0.45,
        "AWB did not sufficiently neutralize warm cast: before={before:?} (err={err_before}), after={after:?} (err={err_after})"
    );

    let cool_scene = colorchecker_like_frame(160, 120, [0.68, 0.96, 1.38]);
    let est_cool = estimate_auto_wb(&cool_scene, &AutoContext::default()).unwrap();
    assert!(
        est_cool.temperature > 15.0,
        "cool cast should yield positive temperature, got {}",
        est_cool.temperature
    );
}

#[test]
fn auto_wb_resists_monochromatic_green_dominance() {
    // 75% solid green background + 25% neutral gray textured object under daylight
    let green_dominant = make_frame(160, 120, |x, y| {
        if x > 110 && y > 30 && y < 95 {
            let v = if ((x / 4) + (y / 4)) % 2 == 0 { 110 } else { 195 };
            [v, v, v, 255]
        } else {
            [52, 148, 56, 255]
        }
    });
    let est = estimate_auto_wb(&green_dominant, &AutoContext::default()).unwrap();
    assert!(
        est.tint.abs() < 30.0,
        "ensemble AWB overreacted to green foliage like naive Gray World: tint={}",
        est.tint
    );
}

#[test]
fn auto_adjust_handles_underexposed_hazy_backlit_and_lowkey_scenes() {
    // 1. Underexposed scene with a small bright window highlight
    let underexposed = make_frame(160, 120, |x, y| {
        if x > 135 && y < 25 {
            [238, 238, 238, 255]
        } else {
            let v = (30 + ((x + y) % 35)) as u8;
            [v, v + 3, v + 1, 255]
        }
    });
    let r_under = auto_adjust(&underexposed, &AutoContext::default()).unwrap();
    assert!(
        r_under.params.exposure > 0.35 || r_under.params.shadows > 20.0,
        "underexposed photo should be brightened: {:?}",
        r_under.params
    );

    // 2. Hazy scene
    let hazy = make_frame(160, 120, |x, y| {
        let base = if ((x / 8) + (y / 8)) % 2 == 0 { 60.0 } else { 130.0 };
        let v = (base * 0.4 + 225.0 * 0.6) as u8;
        [v, v, v.saturating_add(4), 255]
    });
    let r_hazy = auto_adjust(&hazy, &AutoContext::default()).unwrap();
    assert_eq!(r_hazy.scene_class, SceneClass::HazyLowContrast);
    assert!(
        r_hazy.params.dehaze > 15.0,
        "hazy scene should trigger dehaze: {:?}",
        r_hazy.params
    );

    // 3. Backlit high DR scene
    let backlit = make_frame(160, 120, |x, y| {
        let center = x > 45 && x < 115 && y > 30 && y < 95;
        if center {
            let v = if ((x / 5) + (y / 5)) % 2 == 0 { 22 } else { 38 };
            [v, v, v, 255]
        } else {
            [236, 240, 246, 255]
        }
    });
    let r_backlit = auto_adjust(&backlit, &AutoContext::default()).unwrap();
    assert_eq!(r_backlit.scene_class, SceneClass::BacklitHighDr);
    assert!(r_backlit.params.shadows > 15.0);
    assert!(r_backlit.params.highlights < -10.0);
    assert!(r_backlit.params.local_tone_fusion > 0.0);

    let r_no_fusion = auto_adjust(
        &backlit,
        &AutoContext {
            enable_local_fusion: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_no_fusion.params.local_tone_fusion, 0.0);

    // 4. Intentional low-key night scene (dark sky + sparse bright streetlights)
    let night = make_frame(160, 120, |x, y| {
        let lamp = (x.abs_diff(40) < 4 && y.abs_diff(40) < 4)
            || (x.abs_diff(120) < 4 && y.abs_diff(70) < 4);
        if lamp {
            [250, 220, 150, 255]
        } else {
            let v = (6 + ((x * 3 + y) % 8)) as u8;
            [v, v + 1, v + 4, 255]
        }
    });
    let r_night = auto_adjust(&night, &AutoContext::default()).unwrap();
    assert_eq!(r_night.scene_class, SceneClass::LowKey);
    assert!(
        r_night.params.exposure < 1.0,
        "low-key night scene must not be over-brightened into noisy gray: {:?}",
        r_night.params
    );

    // 5. Determinism check
    let r_backlit_2 = auto_adjust(&backlit, &AutoContext::default()).unwrap();
    assert_eq!(r_backlit.params.fingerprint(), r_backlit_2.params.fingerprint());
}

#[test]
fn tone_curve_fritsch_carlson_is_monotone_and_affects_luma_and_rgb() {
    use lumaview_adjust::{CurvePoint, ToneCurveParams, sample_monotone_curve_lut};

    // Steep step-like curve that naive Catmull-Rom would overshoot, Fritsch-Carlson must stay monotone
    let pts = vec![
        CurvePoint::new(0.0, 0.0),
        CurvePoint::new(0.25, 0.15),
        CurvePoint::new(0.50, 0.65),
        CurvePoint::new(0.75, 0.85),
        CurvePoint::new(1.0, 1.0),
    ];
    let lut = sample_monotone_curve_lut(&pts);
    for w in lut.windows(2) {
        assert!(
            w[1] >= w[0] - 1e-5,
            "Fritsch-Carlson curve must never overshoot downward: {} -> {}",
            w[0],
            w[1]
        );
    }

    // Apply lifted midtone Luma curve + warm Red curve
    let gray = make_frame(48, 48, |_, _| [120, 120, 120, 255]);
    let curve = ToneCurveParams {
        luma: vec![
            CurvePoint::new(0.0, 0.05),
            CurvePoint::new(0.5, 0.68),
            CurvePoint::new(1.0, 1.0),
        ],
        red: vec![
            CurvePoint::new(0.0, 0.0),
            CurvePoint::new(0.5, 0.62),
            CurvePoint::new(1.0, 1.0),
        ],
        ..Default::default()
    };
    let params = AdjustmentParams {
        tone_curve: curve,
        ..Default::default()
    };
    assert!(!params.is_identity());
    let out = apply_adjustments(&gray, &params, RenderQuality::Preview, None).unwrap();
    let rgb = mean_rgb(&out, 4, 4, 44, 44);
    assert!(rgb[1] > 145.0, "luma curve should brighten mid-gray: {rgb:?}");
    assert!(rgb[0] > rgb[2] + 15.0, "red curve should warm red over blue: {rgb:?}");

    // Eye toggle off restores identity
    let disabled = AdjustmentParams {
        enabled_curve: false,
        ..params
    };
    assert!(disabled.is_identity());
}

#[test]
fn selective_hsl_targets_specific_hue_and_preserves_neutral_gray() {
    use lumaview_adjust::{HslBand, HslParams};

    // Left: neutral gray, Middle: sky blue, Right: warm skin orange
    let frame = make_frame(96, 32, |x, _| {
        if x < 32 {
            [130, 130, 130, 255]
        } else if x < 64 {
            [60, 135, 225, 255]
        } else {
            [225, 150, 95, 255]
        }
    });
    let hsl = HslParams {
        blue: HslBand {
            hue: 0.0,
            saturation: 40.0,
            luminance: -55.0,
        },
        orange: HslBand {
            hue: 0.0,
            saturation: -20.0,
            luminance: 35.0,
        },
        ..Default::default()
    };
    let out = apply_adjustments(
        &frame,
        &AdjustmentParams {
            hsl,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();

    let gray_after = mean_rgb(&out, 4, 4, 28, 28);
    assert!(
        (gray_after[0] - 130.0).abs() < 3.0 && (gray_after[2] - 130.0).abs() < 3.0,
        "neutral gray must stay untouched by HSL: {gray_after:?}"
    );
    let blue_before = mean_rgb(&frame, 36, 4, 60, 28);
    let blue_after = mean_rgb(&out, 36, 4, 60, 28);
    assert!(
        blue_after[1] < blue_before[1] - 12.0,
        "blue luminance -55 should darken sky blue: {blue_before:?} -> {blue_after:?}"
    );
    let orange_before = mean_rgb(&frame, 68, 4, 92, 28);
    let orange_after = mean_rgb(&out, 68, 4, 92, 28);
    assert!(
        orange_after[1] > orange_before[1] + 8.0,
        "orange luminance +35 should brighten skin orange: {orange_before:?} -> {orange_after:?}"
    );
}

#[test]
fn split_toning_sharpen_vignette_and_wb_eyedropper_work_correctly() {
    use lumaview_adjust::{SplitToningParams, pick_white_balance_from_srgb, slider_to_approx_kelvin};

    // Split toning: teal shadows (210°) + warm amber highlights (40°)
    let gradient = make_frame(96, 32, |x, _| {
        let v = if x < 48 { 45 } else { 215 };
        [v, v, v, 255]
    });
    let toned = apply_adjustments(
        &gradient,
        &AdjustmentParams {
            split_toning: SplitToningParams {
                shadows_hue: 215.0,
                shadows_sat: 65.0,
                highlights_hue: 42.0,
                highlights_sat: 65.0,
                balance: 0.0,
            },
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let dark_rgb = mean_rgb(&toned, 4, 4, 44, 28);
    let hi_rgb = mean_rgb(&toned, 52, 4, 92, 28);
    assert!(
        dark_rgb[2] > dark_rgb[0] + 6.0,
        "cool shadow tint should raise B over R: {dark_rgb:?}"
    );
    assert!(
        hi_rgb[0] > hi_rgb[2] + 8.0,
        "warm highlight tint should raise R over B: {hi_rgb:?}"
    );

    // Radial vignette darkens corners while preserving center
    let flat = make_frame(120, 120, |_, _| [160, 160, 160, 255]);
    let vig = apply_adjustments(
        &flat,
        &AdjustmentParams {
            vignette: -75.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    let center = mean_rgb(&vig, 48, 48, 72, 72)[1];
    let corner = mean_rgb(&vig, 0, 0, 12, 12)[1];
    assert!(
        center > 152.0 && corner < center - 30.0,
        "negative vignette must darken corners while keeping center: center={center}, corner={corner}"
    );

    // Sharpen enhances edge contrast without crashing
    let edge = make_frame(96, 96, |x, _| {
        let v = if x < 48 { 90 } else { 150 };
        [v, v, v, 255]
    });
    let sharp = apply_adjustments(
        &edge,
        &AdjustmentParams {
            sharpen: 80.0,
            ..Default::default()
        },
        RenderQuality::Full,
        None,
    )
    .unwrap();
    assert!(luma_std(&sharp, 42, 16, 54, 80) >= luma_std(&edge, 42, 16, 54, 80));

    // Gray-point WB eyedropper neutralizes a warm-tinted gray sample
    let (temp, tint) = pick_white_balance_from_srgb([210, 178, 130]);
    assert!(temp < -10.0, "warm gray sample must produce negative cooling temp: {temp}");
    assert!(tint.abs() < 60.0);
    assert_eq!(slider_to_approx_kelvin(0.0), 6500);
    assert!(slider_to_approx_kelvin(50.0) > 7500);
    assert!(slider_to_approx_kelvin(-50.0) < 5600);
}

#[test]
fn local_adaptive_lut_adapts_weights_to_scene_and_renders_valid_output() {
    use lumaview_adjust::run_local_adaptive_lut;

    // Portrait-like warm skin frame vs hazy landscape frame
    let portrait = make_frame(160, 120, |x, y| {
        if x > 45 && x < 115 && y > 25 && y < 105 {
            [218, 168, 138, 255]
        } else {
            [95, 102, 112, 255]
        }
    });
    let (report, profile_label) = run_local_adaptive_lut(&portrait, &AutoContext::default()).unwrap();
    assert!(report.params.adaptive_lut_strength > 0.0);
    let w_sum: f32 = report.params.adaptive_lut_weights.iter().sum();
    assert!((w_sum - 1.0).abs() < 0.02, "basis weights must normalize to 1: {w_sum}");
    assert!(!profile_label.is_empty());

    let rendered = apply_adjustments(&portrait, &report.params, RenderQuality::Preview, None).unwrap();
    assert_eq!(rendered.width, portrait.width);
    assert_eq!(rendered.height, portrait.height);
}

#[test]
fn ai_protocol_builds_request_parses_response_and_verifier_clamps_clipping() {
    use lumaview_adjust::ai_protocol::{
        base64_encode, build_openai_vision_request, extract_json_object,
        parse_and_verify_ai_response,
    };

    assert_eq!(base64_encode(b"LumaView"), "THVtYVZpZXc=");
    assert_eq!(base64_encode(b"ab"), "YWI=");
    assert_eq!(base64_encode(b"a"), "YQ==");

    let frame = colorchecker_like_frame(160, 120, [1.1, 1.0, 0.9]);
    let req_bytes = build_openai_vision_request("deepseek-flash", &frame, false, "电影胶片感").unwrap();
    let req_json: serde_json::Value = serde_json::from_slice(&req_bytes).unwrap();
    assert_eq!(req_json["model"], "deepseek-flash");
    let sys_prompt = req_json["messages"][0]["content"].as_str().unwrap();
    assert!(sys_prompt.contains("铁律"), "beginner-proof system prompt must be embedded");
    let img_url = req_json["messages"][1]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap();
    assert!(img_url.starts_with("data:image/jpeg;base64,"));

    // Extract JSON even when wrapped in <think> + ```json fences
    let noisy = "<think>先分析一下画面...</think>\n```json\n{\"summary\":\"ok\",\"params\":{\"exposure\":0.5}}\n```";
    assert_eq!(
        extract_json_object(noisy).unwrap(),
        r#"{"summary":"ok","params":{"exposure":0.5}}"#
    );

    // CandidateVerifier must catch extreme highlight blowout from an over-eager VLM response
    let bright_frame = make_frame(160, 120, |x, _| {
        let v = (170 + (x % 50)) as u8;
        [v, v, v, 255]
    });
    let aggressive_vlm_http = serde_json::json!({
        "choices": [{
            "message": {
                "content": r#"```json
{
  "diagnosis": "画面需要提亮",
  "summary": "大曝光提亮并压蓝",
  "params": {
    "exposure": 2.4,
    "whites": 70,
    "hsl": { "blue": { "hue": -5, "saturation": 18, "luminance": -20 } },
    "tone_curve_luma": [[0, 10], [128, 138], [255, 250]],
    "split_toning": { "shadows_hue": 210, "shadows_sat": 14, "highlights_hue": 40, "highlights_sat": 10, "balance": 0 }
  }
}
```"#
            }
        }]
    })
    .to_string();

    let verified = parse_and_verify_ai_response(200, &aggressive_vlm_http, &bright_frame).unwrap();
    assert!(
        verified.params.exposure < 2.0,
        "CandidateVerifier must dampen aggressive highlight-clipping exposure: {}",
        verified.params.exposure
    );
    assert!(
        !verified.warnings.is_empty(),
        "CandidateVerifier must record guardrail warning when dampening"
    );
    assert_eq!(verified.params.hsl.blue.luminance, -20.0);
    assert_eq!(verified.params.tone_curve.luma.len(), 3);
    assert_eq!(verified.params.split_toning.shadows_hue, 210.0);

    // Non-200 error translates cleanly
    let err = parse_and_verify_ai_response(
        401,
        r#"{"error":{"message":"Incorrect API key"}}"#,
        &bright_frame,
    )
    .unwrap_err();
    assert!(err.contains("401"));
}
