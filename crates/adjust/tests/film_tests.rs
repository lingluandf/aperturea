use std::sync::Arc;

use lumaview_adjust::film_ai::{
    FiveKBasisLuts, build_ai_adapted_film_params, build_ai_master_presets,
    build_ai_natural_retouch_params, build_fallback_heuristic_masks,
    build_masks_from_neural_outputs, recommend_film_stocks,
};
use lumaview_adjust::film_catalog::{BUILTIN_FILM_STOCKS, find_builtin_film, resolve_film_transform};
use lumaview_adjust::lut_io::{load_hald_clut_file, parse_cube_str};
use lumaview_adjust::{
    AdjustmentParams, AutoContext, RenderQuality, apply_adjustments,
    apply_adjustments_with_context, render_film_thumbnail_preview,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};

fn make_test_frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> DecodedFrame {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&f(x, y));
        }
    }
    DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(px),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    }
}

#[test]
fn legacy_v2_params_deserialize_cleanly_as_identity() {
    let legacy_json = r#"{"version":2,"temperature":0.0,"exposure":0.0}"#;
    let parsed: AdjustmentParams = serde_json::from_str(legacy_json).expect("legacy json");
    assert!(parsed.is_identity());
    assert!(parsed.film_id.is_empty());
    assert!(parsed.enabled_film);
    assert_eq!(parsed.film_grain, 0.0);
    assert_eq!(parsed.film_halation, 0.0);
}

#[test]
fn all_20_builtin_film_stocks_resolve_and_render_validly() {
    assert_eq!(BUILTIN_FILM_STOCKS.len(), 20);
    let src = make_test_frame(64, 64, |x, y| {
        let r = (x * 4).min(255) as u8;
        let g = (y * 4).min(255) as u8;
        let b = (((x + y) * 2) % 256) as u8;
        [b, g, r, 255]
    });

    for stock in BUILTIN_FILM_STOCKS {
        let xf = resolve_film_transform(stock.id)
            .unwrap_or_else(|| panic!("failed to resolve stock {}", stock.id));
        let mid = xf.eval_srgb([0.5, 0.45, 0.4]);
        for c in mid {
            assert!(c.is_finite() && (0.0..=1.0).contains(&c), "stock {} invalid", stock.id);
        }

        let p = AdjustmentParams {
            film_id: stock.id.to_string(),
            film_strength: stock.default_strength,
            film_grain: stock.default_grain,
            film_halation: stock.default_halation,
            film_bloom: stock.default_bloom,
            ..Default::default()
        };
        assert!(!p.is_identity(), "stock {} should not be identity", stock.id);

        let out = apply_adjustments(&src, &p, RenderQuality::Preview, None)
            .unwrap_or_else(|e| panic!("stock {} render failed: {e}", stock.id));
        assert_eq!(out.bgra_pixels.len(), src.bgra_pixels.len());
        // Alpha strictly preserved
        assert!(out.bgra_pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        // Must actually transform pixels
        assert_ne!(out.bgra_pixels.as_slice(), src.bgra_pixels.as_slice());

        // Thumbnail preview fast path works for all 20 stocks
        let thumb = render_film_thumbnail_preview(&src, stock.id);
        assert_eq!(thumb.width, 64);
    }
}

#[test]
fn monochrome_stocks_desaturate_strongly() {
    let vivid = make_test_frame(32, 32, |_, _| [20, 40, 220, 255]); // vivid red in BGRA
    for id in ["kodak-trix-400", "fuji-acros-100", "leica-monochrom", "ricoh-gr-hibw"] {
        assert!(find_builtin_film(id).unwrap().is_monochrome);
        let p = AdjustmentParams {
            film_id: id.to_string(),
            film_strength: 1.0,
            ..Default::default()
        };
        let out = apply_adjustments(&vivid, &p, RenderQuality::Full, None).unwrap();
        let px = &out.bgra_pixels[0..4];
        let spread = px[0].max(px[1]).max(px[2]) - px[0].min(px[1]).min(px[2]);
        assert!(spread <= 18, "{id} should be near-monochrome, got BGRA={px:?}");
    }
}

#[test]
fn cube_3d_and_hald_clut_parsers_roundtrip_accurately() {
    // Minimal 2³ Adobe .cube inverting red & green cleanly
    let cube = "\
TITLE \"Test Swap\"
LUT_3D_SIZE 2
0.0 0.0 0.0
0.0 1.0 0.0
1.0 0.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
0.0 1.0 1.0
1.0 0.0 1.0
1.0 1.0 1.0
";
    let lut = parse_cube_str(cube, "fallback").unwrap();
    assert_eq!(lut.title, "Test Swap");
    assert_eq!(lut.size, 2);
    let out = lut.sample_srgb([0.8, 0.2, 0.5]);
    assert!((out[0] - 0.2).abs() < 1e-4);
    assert!((out[1] - 0.8).abs() < 1e-4);
    assert!((out[2] - 0.5).abs() < 1e-4);

    // HaldCLUT level 2 (8×8 PNG -> 4³ identity LUT)
    let tmp = std::env::temp_dir().join("lumaview_test_hald_l2.png");
    let mut img = image::RgbImage::new(8, 8);
    let dim = 4u32;
    for b in 0..dim {
        for g in 0..dim {
            for r in 0..dim {
                let idx = r + g * dim + b * dim * dim;
                let x = idx % 8;
                let y = idx / 8;
                img.put_pixel(
                    x,
                    y,
                    image::Rgb([
                        ((r * 255) / (dim - 1)) as u8,
                        ((g * 255) / (dim - 1)) as u8,
                        ((b * 255) / (dim - 1)) as u8,
                    ]),
                );
            }
        }
    }
    img.save(&tmp).unwrap();
    let hald = load_hald_clut_file(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);
    let s = hald.sample_srgb([0.33, 0.66, 0.90]);
    assert!((s[0] - 0.33).abs() < 0.02);
    assert!((s[1] - 0.66).abs() < 0.02);
    assert!((s[2] - 0.90).abs() < 0.02);
}

#[test]
fn halation_adds_warm_red_glow_and_respects_sky_suppression_gate() {
    // Dark night frame with a bright white point light in center
    let night = make_test_frame(96, 96, |x, y| {
        let dx = x as i32 - 48;
        let dy = y as i32 - 48;
        if dx * dx + dy * dy <= 25 {
            [255, 255, 255, 255]
        } else {
            [12, 12, 12, 255]
        }
    });

    let p = AdjustmentParams {
        film_id: "cinestill-800t".to_string(),
        film_strength: 0.0, // isolate optical halation
        film_halation: 80.0,
        ..Default::default()
    };

    // Ungated (lamp allowed)
    let out_lamp = apply_adjustments(&night, &p, RenderQuality::Full, None).unwrap();
    let halo_idx = (48 * 96 + 56) * 4; // 8px outside the bright dot
    let r_lamp = out_lamp.bgra_pixels[halo_idx + 2];
    let b_lamp = out_lamp.bgra_pixels[halo_idx];
    assert!(
        r_lamp > 28 && r_lamp > b_lamp + 10,
        "expected red-orange halation glow, got BGRA={:?}",
        &out_lamp.bgra_pixels[halo_idx..halo_idx + 4]
    );

    // Now simulate daytime sky semantic gate (all sky -> halation_gate = 0.06)
    let mut sky_masks = build_fallback_heuristic_masks(&night);
    sky_masks.halation_gate.fill(0.06);
    let out_sky = apply_adjustments_with_context(
        &night,
        &p,
        RenderQuality::Full,
        Some(&sky_masks),
        None,
    )
    .unwrap();
    let r_sky = out_sky.bgra_pixels[halo_idx + 2];
    assert!(
        r_sky < r_lamp / 2,
        "daytime sky gate should strongly suppress halation: lamp_r={r_lamp}, sky_r={r_sky}"
    );
}

#[test]
fn film_grain_is_deterministic_and_zero_flicker() {
    let mid = make_test_frame(96, 96, |_, _| [118, 120, 122, 255]);
    let p = AdjustmentParams {
        film_grain: 48.0,
        ..Default::default()
    };
    let a = apply_adjustments(&mid, &p, RenderQuality::Preview, None).unwrap();
    let b = apply_adjustments(&mid, &p, RenderQuality::Preview, None).unwrap();
    assert_eq!(a.bgra_pixels.as_slice(), b.bgra_pixels.as_slice());
    assert_ne!(a.bgra_pixels.as_slice(), mid.bgra_pixels.as_slice());
}

#[test]
fn semantic_decoder_and_recommender_adapt_by_scene_type() {
    // 1. Night neon frame with ADE20K lights & buildings
    let night = make_test_frame(64, 64, |x, y| {
        if (x > 26 && x < 34) && (y > 26 && y < 34) {
            [240, 245, 255, 255]
        } else {
            [18, 20, 24, 255]
        }
    });
    let mut seg = vec![0.0f32; 150 * 8 * 8];
    // Fill with building (1) and streetlights (87)
    for sp in 0..64 {
        seg[64 + sp] = 3.0;
    }
    for sp in [27, 28, 35, 36] {
        seg[87 * 64 + sp] = 9.0;
    }
    let masks = build_masks_from_neural_outputs(
        &night,
        Some((&seg, 150, 8, 8)),
        None,
        None,
        "Intel AI Boost NPU".into(),
        14,
    );
    assert!(masks.stats.used_neural_models);
    assert!(masks.stats.night_score > 0.5);
    let recs = recommend_film_stocks(&night, Some(&masks));
    assert_eq!(recs.len(), 3);
    assert!(
        recs.iter().any(|r| r.stock_id == "cinestill-800t" || r.stock_id == "kodak-2383"),
        "expected night cinema recommendation, got {recs:?}"
    );

    // 2. Portrait frame with MediaPipe face skin (class 3) -> recommends Portra 400 / Pro 400H
    let portrait = make_test_frame(64, 64, |_, _| [140, 175, 215, 255]);
    let mut selfie = vec![0.0f32; 16 * 16 * 6];
    for i in 0..256 {
        selfie[i * 6 + 3] = 8.0; // face_skin
    }
    let p_masks = build_masks_from_neural_outputs(
        &portrait,
        None,
        Some((&selfie, 16, 16, 6)),
        None,
        "Intel AI Boost NPU".into(),
        9,
    );
    assert!(p_masks.stats.skin_ratio > 0.6);
    let p_recs = recommend_film_stocks(&portrait, Some(&p_masks));
    assert!(
        p_recs.iter().any(|r| r.stock_id == "kodak-portra-400" || r.stock_id == "fuji-pro-400h"),
        "expected portrait film recommendation, got {p_recs:?}"
    );

    let adapted = build_ai_adapted_film_params(
        &portrait,
        "kodak-portra-400",
        &AdjustmentParams::default(),
        Some(&p_masks),
        &AutoContext::default(),
    );
    assert_eq!(adapted.params.film_id, "kodak-portra-400");
    assert!(adapted.params.film_skin_protect >= 0.7);
    assert!(adapted.summary.contains("NPU"));
}

#[test]
fn fivek_iad3dlut_binary_format_fuses_correctly() {
    // Build a synthetic 2³ 3-basis IAD3DLUT file where LUT 0 = identity, LUT 1/2 = zero
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"IAD3DLUT");
    bytes.extend_from_slice(&1u32.to_le_bytes()); // version
    bytes.extend_from_slice(&2u32.to_le_bytes()); // dim = 2
    bytes.extend_from_slice(&3u32.to_le_bytes()); // num_luts = 3
    bytes.extend_from_slice(&0u32.to_le_bytes()); // reserved
    let mut lut0 = vec![0.0f32; 3 * 8];
    for bi in 0..2 {
        for gi in 0..2 {
            for ri in 0..2 {
                let sp = (bi * 2 + gi) * 2 + ri;
                lut0[sp] = ri as f32;
                lut0[8 + sp] = gi as f32;
                lut0[16 + sp] = bi as f32;
            }
        }
    }
    for f in &lut0 {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for _ in 0..(2 * 3 * 8) {
        bytes.extend_from_slice(&0.0f32.to_le_bytes());
    }
    let basis = FiveKBasisLuts::from_bytes(&bytes).unwrap();
    let fused = basis.fuse_weights(&[1.0, 0.0, 0.0]);
    let s = fused.sample_srgb([0.25, 0.60, 0.85]);
    assert!((s[0] - 0.25).abs() < 1e-4);
    assert!((s[1] - 0.60).abs() < 1e-4);
    assert!((s[2] - 0.85).abs() < 1e-4);
}

#[test]
fn cloud_vlm_protocol_parses_builtin_film_id_and_rejects_unknown_id() {
    let frame = make_test_frame(64, 64, |_, _| [80, 90, 100, 255]);
    let ok_body = r#"{
        "choices": [{
            "message": {
                "content": "{\"diagnosis\":\"夜景霓虹\",\"summary\":\"CineStill 800T 夜景\",\"params\":{\"temperature\":-8,\"film_id\":\"cinestill-800t\",\"film_halation\":72,\"film_grain\":30}}"
            }
        }]
    }"#;
    let res = lumaview_adjust::ai_protocol::parse_and_verify_ai_response(200, ok_body, &frame)
        .expect("parse film response");
    assert_eq!(res.params.film_id, "cinestill-800t");
    assert_eq!(res.params.film_halation, 72.0);
    assert_eq!(res.params.film_grain, 30.0);

    let bad_body = r#"{
        "choices": [{
            "message": {
                "content": "{\"diagnosis\":\"test\",\"summary\":\"test\",\"params\":{\"film_id\":\"nonexistent-film-999\"}}"
            }
        }]
    }"#;
    let res_bad = lumaview_adjust::ai_protocol::parse_and_verify_ai_response(200, bad_body, &frame)
        .expect("parse unknown film response");
    assert!(res_bad.params.film_id.is_empty());
    assert!(res_bad.warnings.iter().any(|w| w.contains("未知胶片")));
}

#[test]
fn ai_master_closed_loop_refines_post_film_backlit_portrait_and_prevents_param_leakage() {
    // Construct a backlit portrait: bright sky top 45% + dark underexposed face bottom center
    let backlit = make_test_frame(96, 96, |x, y| {
        if y < 44 {
            [242, 232, 222, 255] // very bright blue-white sky
        } else if (28..68).contains(&x) && (46..86).contains(&y) {
            [42, 54, 72, 255] // dark underexposed warm skin
        } else {
            [36, 40, 44, 255]
        }
    });

    // Build neural masks: top 45% sky (ADE class 2), center bottom face (MediaPipe class 3)
    let mut seg = vec![0.0f32; 150 * 16 * 16];
    for sy in 0..7 {
        for sx in 0..16 {
            seg[2 * 256 + sy * 16 + sx] = 8.0; // ADE_SKY
        }
    }
    for sy in 7..15 {
        for sx in 5..11 {
            seg[12 * 256 + sy * 16 + sx] = 8.0; // ADE_PERSON
        }
    }
    let mut selfie = vec![0.0f32; 16 * 16 * 6];
    for sy in 8..14 {
        for sx in 5..11 {
            selfie[(sy * 16 + sx) * 6 + 3] = 9.0; // face_skin
        }
    }

    let masks = build_masks_from_neural_outputs(
        &backlit,
        Some((&seg, 150, 16, 16)),
        Some((&selfie, 16, 16, 6)),
        None,
        "Intel AI Boost NPU".into(),
        18,
    );
    assert!(masks.stats.face_ratio > 0.08);
    assert!(masks.stats.sky_ratio > 0.30);
    assert!(masks.stats.backlit_ev > 1.0);

    // 1. Compare naive film-only Kodak 2383 vs Closed-Loop AI Master Kodak 2383!
    let naive_p = AdjustmentParams {
        film_id: "kodak-2383".to_string(),
        film_strength: 0.90,
        film_ai_adapt: 0.0,
        ..Default::default()
    };
    let naive_out = apply_adjustments(&backlit, &naive_p, RenderQuality::Preview, None).unwrap();

    let master = build_ai_adapted_film_params(
        &backlit,
        "kodak-2383",
        &AdjustmentParams::default(),
        Some(&masks),
        &AutoContext::default(),
    );
    let master_out = apply_adjustments_with_context(
        &backlit,
        &master.params,
        RenderQuality::Preview,
        Some(&masks),
        None,
    )
    .unwrap();

    // Measure actual face center luminance (x=48, y=64): Master Solver MUST visibly rescue face!
    let face_off = (64 * 96 + 48) * 4;
    let naive_face_y = 0.2126 * naive_out.bgra_pixels[face_off + 2] as f32
        + 0.7152 * naive_out.bgra_pixels[face_off + 1] as f32
        + 0.0722 * naive_out.bgra_pixels[face_off] as f32;
    let master_face_y = 0.2126 * master_out.bgra_pixels[face_off + 2] as f32
        + 0.7152 * master_out.bgra_pixels[face_off + 1] as f32
        + 0.0722 * master_out.bgra_pixels[face_off] as f32;
    assert!(
        master_face_y > naive_face_y + 18.0,
        "Master closed-loop should rescue dark backlit face after 2383: naive={naive_face_y:.1}, master={master_face_y:.1}, params={:?}",
        master.params
    );
    assert!(
        master.params.highlights < 0.0 && (master.params.shadows > 0.0 || master.params.exposure > 0.0),
        "Master should populate real white-box basic controls: {:?}",
        master.params
    );
    assert!(
        !master.params.tone_curve.is_identity(),
        "Full-tool AI Agent must sculpt a real monotone Tone Curve!"
    );
    assert!(
        !master.params.split_toning.is_identity(),
        "Full-tool AI Agent must orchestrate OkLab Split Toning!"
    );
    assert!(
        master.params.local_tone_fusion > 0.0,
        "Full-tool AI Agent must activate local_tone_fusion HDR on high-EV backlit portraits!"
    );
    assert!(
        master.used_tools.len() >= 5,
        "Full-tool AI Agent should report at least 5 orchestrated tools, got {:?}",
        master.used_tools
    );
    assert!(!master.tune_tags.is_empty());

    // Natural film-free AI retouch works with zero film LUT
    let natural = build_ai_natural_retouch_params(&backlit, Some(&masks), &AutoContext::default());
    assert!(natural.params.film_id.is_empty());
    assert!(!natural.params.tone_curve.is_identity());
    assert!(natural.params.local_tone_fusion > 0.0);

    // 2. Build Top-3 diverse AI Master Presets -> must be 3 unique stocks with badges & solved params
    let presets = build_ai_master_presets(&backlit, Some(&masks), &AutoContext::default());
    assert_eq!(presets.len(), 3);
    assert_ne!(presets[0].stock_id, presets[1].stock_id);
    assert_ne!(presets[1].stock_id, presets[2].stock_id);
    assert_ne!(presets[0].stock_id, presets[2].stock_id);
    for p in &presets {
        assert!(!p.master_badge.is_empty());
        assert!(!p.tune_tags.is_empty());
        assert_eq!(p.params.film_id, p.stock_id);
    }

    // 3. Zero parameter leakage: passing a heavily-modified previous `base` must NOT contaminate
    //    the newly solved AI Master Filter!
    let mut polluted = AdjustmentParams::default();
    polluted.hsl.magenta.hue = 95.0;
    polluted.vignette = 88.0;
    let clean = build_ai_adapted_film_params(
        &backlit,
        "kodak-portra-400",
        &polluted,
        Some(&masks),
        &AutoContext::default(),
    );
    assert_eq!(
        clean.params.hsl.magenta.hue, 0.0,
        "Master solver must start clean and never leak previous preset HSL!"
    );
}

#[test]
fn ai_master_closed_loop_enhances_flat_hazy_landscape_post_film() {
    // Flat hazy daylight landscape: upper pale blue sky, lower low-contrast misty green foliage
    let hazy = make_test_frame(96, 96, |x, y| {
        let var = ((x + y) % 12) as u8;
        if y < 44 {
            [205 + var, 185 + var, 165 + var, 255] // washed pale blue sky
        } else {
            [118 + var, 142 + var, 122 + var, 255] // hazy muted green foliage
        }
    });
    let mut seg = vec![0.0f32; 150 * 16 * 16];
    for sy in 0..7 {
        for sx in 0..16 {
            seg[2 * 256 + sy * 16 + sx] = 8.0; // ADE_SKY
        }
    }
    for sy in 7..16 {
        for sx in 0..16 {
            seg[4 * 256 + sy * 16 + sx] = 8.0; // ADE_TREE
        }
    }
    let masks = build_masks_from_neural_outputs(
        &hazy,
        Some((&seg, 150, 16, 16)),
        None,
        None,
        "Intel AI Boost NPU".into(),
        12,
    );
    let master = build_ai_adapted_film_params(
        &hazy,
        "fuji-classic-chrome",
        &AdjustmentParams::default(),
        Some(&masks),
        &AutoContext::default(),
    );
    assert!(
        master.params.blacks < 0.0 || master.params.contrast > 0.0 || master.params.dehaze > 0.0,
        "Flat hazy landscape should get contrast/blacks/dehaze punch: {:?}",
        master.params
    );
    assert!(
        master.params.clarity > 0.0 && master.params.sharpen > 0.0,
        "Landscape should receive crisp clarity & sharpening: {:?}",
        master.params
    );
    assert!(
        master.params.hsl.blue.luminance < 0.0,
        "Pale daytime sky should get selective blue HSL deepening: {:?}",
        master.params.hsl.blue
    );
}

#[test]
fn white_studio_backdrop_rejects_false_sky_and_blue_sky_deepening() {
    // Pure white studio backdrop wrapping top + lower side margins, portrait face in center
    let studio = make_test_frame(96, 96, |x, y| {
        if (28..68).contains(&x) && (20..76).contains(&y) {
            [140, 175, 215, 255] // portrait skin
        } else {
            [252, 252, 252, 255] // pure white studio backdrop
        }
    });
    // Simulate outdoor-trained SegFormer mistakenly labeling the white backdrop as ADE_SKY (2)
    let mut seg = vec![0.0f32; 150 * 16 * 16];
    for i in 0..256 {
        seg[2 * 256 + i] = 8.0; // false ADE_SKY everywhere
    }
    let mut selfie = vec![0.0f32; 16 * 16 * 6];
    for sy in 3..12 {
        for sx in 5..11 {
            selfie[(sy * 16 + sx) * 6 + 3] = 9.0; // face_skin
        }
    }
    let masks = build_masks_from_neural_outputs(
        &studio,
        Some((&seg, 150, 16, 16)),
        Some((&selfie, 16, 16, 6)),
        None,
        "Intel AI Boost NPU".into(),
        15,
    );
    assert!(
        masks.stats.sky_ratio < 0.01,
        "pure-white studio backdrop must reject false ADE_SKY, got sky_ratio={}",
        masks.stats.sky_ratio
    );
    assert_eq!(
        masks.stats.theme,
        lumaview_adjust::MasterSceneTheme::Portrait,
        "studio portrait must classify as Portrait, not BacklitPortrait"
    );
    let master = build_ai_adapted_film_params(
        &studio,
        "kodak-portra-400",
        &AdjustmentParams::default(),
        Some(&masks),
        &AutoContext::default(),
    );
    assert_eq!(
        master.params.hsl.blue.luminance, 0.0,
        "white studio backdrop must NOT trigger blue-sky HSL darkening"
    );
    assert!(
        !master.tune_tags.contains("蓝天深化"),
        "white studio backdrop must NOT tag 蓝天深化, got {}",
        master.tune_tags
    );
}
