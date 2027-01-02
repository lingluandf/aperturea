//! AI Scene-Adaptive Film Simulation & Semantic Mask Bridge (pure Rust):
//! - Decodes real ONNX neural outputs from:
//!   1. `SegFormer-B0` (ADE20K 150 classes -> sky / person / foliage / water / building / lamps)
//!   2. `MediaPipe Selfie Multiclass` (6 classes -> face skin / body skin / hair / clothes)
//!   3. `HuiZeng Image-Adaptive-3DLUT` (MIT-Adobe FiveK 3-basis neural pre-normalization LUT)
//! - Falls back cleanly to a fast (<5ms) pure-Rust spatial heuristic mask builder when ONNX
//!   models are not yet downloaded or unavailable.
//! - Powers:
//!   - True semantic skin protection (protects real human faces/skin without misclassifying wood/walls!)
//!   - True semantic sky/foliage film development & daytime-sky Halation suppression
//!   - Subject-aware backlit exposure/WB pre-normalization (NeuralPreset decoupling)
//!   - Scene-aware Top-3 camera/film stock recommendation

use std::path::Path;
use std::sync::Arc;

use lumaview_codec::DecodedFrame;
use rayon::prelude::*;

use crate::adaptive_lut::{extract_content_features, run_local_adaptive_lut};
use crate::color::{
    SplitToningParams, linear_srgb_to_oklab, linear_to_srgb_f32, luma_rec709,
    oklab_to_linear_srgb, srgb_to_linear_f32, srgb_u8_to_linear,
};
use crate::curve::{CurveChannel, CurvePoint, ToneCurveParams};
use crate::depth_fx::{DepthField, SubjectMatte};
use crate::film_catalog::{BUILTIN_FILM_STOCKS, FilmStockMeta, find_builtin_film};
use crate::lut_io::RgbCubeLut;
use crate::neural_fx::{
    NIMA_BATCH_SIZE, RetinexGainField, build_nima_candidates, decode_nima_scores,
    render_nima_batch_tensor, select_best_nima_candidate,
};
use crate::{
    AdjustmentParams, AutoContext, RenderQuality, apply_adjustments_with_context, auto_adjust,
    downsample_frame_for_drag,
};

/// ADE20K 150-class semantic IDs (0-indexed matching `Xenova/segformer-b0-finetuned-ade-512-512`).
const ADE_SKY: usize = 2;
const ADE_PERSON: usize = 12;
const ADE_TREE: usize = 4;
const ADE_GRASS: usize = 9;
const ADE_PLANT: usize = 17;
const ADE_FLOWER: usize = 66;
const ADE_PALM: usize = 72;
const ADE_EARTH: usize = 13;
const ADE_MOUNTAIN: usize = 16;
const ADE_FIELD: usize = 29;
const ADE_ROCK: usize = 34;
const ADE_SAND: usize = 46;
const ADE_HILL: usize = 68;
const ADE_WATER: usize = 21;
const ADE_SEA: usize = 26;
const ADE_RIVER: usize = 60;
const ADE_LAKE: usize = 128;
const ADE_BUILDING: usize = 1;
const ADE_ROAD: usize = 6;
const ADE_SIDEWALK: usize = 11;
const ADE_CAR: usize = 20;
const ADE_HOUSE: usize = 25;
const ADE_SKYSCRAPER: usize = 48;
const ADE_BRIDGE: usize = 61;
const ADE_LAMP: usize = 36;
const ADE_SIGNBOARD: usize = 43;
const ADE_LIGHT: usize = 82;
const ADE_STREETLIGHT: usize = 87;
const ADE_CHANDELIER: usize = 85;
const ADE_WINDOW: usize = 8;
const ADE_WALL: usize = 0;
const ADE_FLOOR: usize = 3;
const ADE_CEILING: usize = 5;
const ADE_BED: usize = 7;
const ADE_TABLE: usize = 15;
const ADE_CHAIR: usize = 19;
const ADE_SOFA: usize = 23;
const ADE_FOOD: usize = 120;
const ADE_ANIMAL: usize = 126;
const ADE_PLATE: usize = 142;
const ADE_GLASS: usize = 147;

/// High-level semantic photographic theme inferred from NPU masks + photometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MasterSceneTheme {
    BacklitPortrait,
    Portrait,
    NightNeon,
    Landscape,
    StreetArchitecture,
    IndoorCafe,
    FoodStillLife,
    #[default]
    Everyday,
}

impl MasterSceneTheme {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::BacklitPortrait => "逆光人像",
            Self::Portrait => "质感人像",
            Self::NightNeon => "夜景霓虹",
            Self::Landscape => "自然风光",
            Self::StreetArchitecture => "城市街拍",
            Self::IndoorCafe => "室内氛围",
            Self::FoodStillLife => "静物美食",
            Self::Everyday => "光影日常",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SemanticSceneStats {
    pub face_ratio: f32,
    pub skin_ratio: f32,
    pub person_ratio: f32,
    pub sky_ratio: f32,
    pub foliage_ratio: f32,
    pub water_ratio: f32,
    pub nature_earth_ratio: f32,
    pub architecture_ratio: f32,
    pub food_ratio: f32,
    pub pet_ratio: f32,
    pub light_source_ratio: f32,
    pub indoor_score: f32,
    pub night_score: f32,
    /// Subject-vs-background backlit differential (EV, positive = subject darker than sky/surround).
    pub backlit_ev: f32,
    /// Estimated high-ISO shadow noise in `[0.0, 1.0]` (used to auto-attenuate synthetic film grain).
    pub source_noise_level: f32,
    /// Distilled MIT-Adobe FiveK NPU retoucher delta cues (`0.0` if FiveK did not run).
    pub fivek_ev_delta: f32,
    pub fivek_contrast_delta: f32,
    pub fivek_warmth_delta: f32,
    pub fivek_chroma_delta: f32,
    pub theme: MasterSceneTheme,
    /// Human-readable active inference device & timing badge, e.g. `"Intel AI Boost NPU"`.
    pub engine_label: String,
    pub inference_ms: u32,
    pub used_neural_models: bool,
    /// NPU Pro 4-pillar capabilities actually active for this photo.
    pub has_depth_model: bool,
    pub has_modnet_matte: bool,
    pub has_retinex_field: bool,
    pub has_nima_judge: bool,
    pub nima_score: Option<f32>,
}

/// Downsampled (typically 128×128) soft semantic masks + NPU Pro high-resolution 3D depth,
/// hair-level subject matte (`512×512`), and guided Retinexformer illumination gain field.
#[derive(Clone, Debug)]
pub struct SemanticFilmMasks {
    pub width: u32,
    pub height: u32,
    /// `[0..1]` probability of verified human face skin (MediaPipe class 3; fallback = `skin_mask`).
    pub face_mask: Vec<f32>,
    /// `[0..1]` probability of real human face / body skin.
    pub skin_mask: Vec<f32>,
    /// `[0..1]` probability of human subject (for backlit portrait exposure calibration).
    pub person_mask: Vec<f32>,
    /// `[0..1]` probability of true sky (for sky development & daytime Halation suppression).
    pub sky_mask: Vec<f32>,
    /// `[0..1]` probability of natural trees/grass/foliage.
    pub foliage_mask: Vec<f32>,
    /// `[0..1]` halation gate: `~0.06` on bright daytime sky, `1.0..1.35` on lamps/neon/buildings.
    pub halation_gate: Vec<f32>,
    /// Optional FiveK neural pre-normalization 3D LUT fused from `fivek_classifier.onnx` + `fivek_luts.bin`.
    pub fivek_pre_lut: Option<Arc<RgbCubeLut>>,
    /// Pillar 1: Normalized `518×518` 3D depth map from `Depth Anything V2 Small FP16`.
    pub depth_field: Option<Arc<DepthField>>,
    /// Pillar 3: Crisp `512×512` foreground alpha matte (`MODNet FP16` + 3D depth fusion).
    pub subject_matte: Option<Arc<SubjectMatte>>,
    /// Pillar 2: Guided `512×512` `Retinexformer` illumination recovery gain map.
    pub retinex_gain: Option<Arc<RetinexGainField>>,
    pub stats: SemanticSceneStats,
}

#[derive(Clone, Debug)]
pub struct FilmRecommendation {
    pub stock_id: &'static str,
    pub master_badge: &'static str,
    pub score: f32,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct FilmAdaptResult {
    pub params: AdjustmentParams,
    /// Concise plain-Chinese scene diagnosis (e.g. "质感人像 · 逆光大光比").
    pub diagnosis: String,
    /// Exact LumaView tools actually invoked & non-identity in `params`.
    pub used_tools: Vec<&'static str>,
    pub tune_tags: String,
    pub summary: String,
    /// Optional NIMA MobileNetV2 aesthetic score (`1.0..10.0`) from NPU closed-loop judge.
    pub nima_score: Option<f32>,
}

/// A fully solved, ready-to-apply **「AI 大师滤镜」** preset:
/// Combines a theme-matched film stock with NPU/GPU-guided full-tool orchestration
/// (film + 3D depth + Retinexformer + HDR fusion + WB + 6-dim light + tone curve + 8-ch HSL + split toning + detail/optics).
#[derive(Clone, Debug)]
pub struct MasterFilmPreset {
    pub stock_id: &'static str,
    pub master_badge: &'static str,
    pub score: f32,
    pub reason: String,
    pub params: AdjustmentParams,
    pub diagnosis: String,
    pub used_tools: Vec<&'static str>,
    pub tune_tags: String,
    pub summary: String,
    pub nima_score: Option<f32>,
}

/// Parsed MIT-Adobe FiveK 3-basis 33³ 3D LUT bundle (`IAD3DLUT` binary format).
#[derive(Clone, Debug)]
pub struct FiveKBasisLuts {
    pub dim: usize,
    pub num_luts: usize,
    /// Stored as `[lut_idx][out_channel][b][g][r]`, total `num_luts * 3 * dim^3` floats.
    pub data: Vec<f32>,
}

impl FiveKBasisLuts {
    /// Loads `image_adaptive_3dlut_luts_srgb.bin` (`IAD3DLUT` magic, version 1, dim=33, num_luts=3).
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("读取 FiveK 基底 LUT 失败: {e}"))?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 24 || &bytes[0..8] != b"IAD3DLUT" {
            return Err("无效的 IAD3DLUT 二进制头".to_string());
        }
        let dim = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let num_luts = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        let expected_floats = num_luts * 3 * dim * dim * dim;
        let expected_bytes = 24 + expected_floats * 4;
        if bytes.len() < expected_bytes || dim < 2 || num_luts == 0 {
            return Err(format!(
                "IAD3DLUT 数据长度不完整: 期望 {expected_bytes} 字节，实际 {} 字节",
                bytes.len()
            ));
        }
        let mut data = Vec::with_capacity(expected_floats);
        for chunk in bytes[24..expected_bytes].as_chunks::<4>().0 {
            data.push(f32::from_le_bytes(*chunk));
        }
        Ok(Self {
            dim,
            num_luts,
            data,
        })
    }

    /// Fuses the 3 FiveK basis LUTs with the neural CNN weights `[w0, w1, w2]` into an `RgbCubeLut`
    /// stored in `[R_slow, G_mid, B_fast]` matching LumaView's tetrahedral LUT evaluator.
    pub fn fuse_weights(&self, weights: &[f32]) -> RgbCubeLut {
        let d = self.dim;
        let d2 = d * d;
        let d3 = d2 * d;
        let lut_stride = 3 * d3;
        let mut table = vec![[0.0f32; 3]; d3];

        // Source axis order verified from corners: [lut, channel(R=0,G=1,B=2), b, g, r]
        for ri in 0..d {
            for gi in 0..d {
                for bi in 0..d {
                    let src_spatial = (bi * d + gi) * d + ri;
                    let mut rgb = [0.0f32; 3];
                    for (k, &wk) in weights.iter().take(self.num_luts).enumerate() {
                        let base = k * lut_stride + src_spatial;
                        rgb[0] += wk * self.data[base];
                        rgb[1] += wk * self.data[base + d3];
                        rgb[2] += wk * self.data[base + 2 * d3];
                    }
                    table[(ri * d + gi) * d + bi] = [
                        rgb[0].clamp(0.0, 1.0),
                        rgb[1].clamp(0.0, 1.0),
                        rgb[2].clamp(0.0, 1.0),
                    ];
                }
            }
        }

        RgbCubeLut {
            title: "FiveK Neural Pre-Norm".to_string(),
            size: d,
            domain_min: [0.0; 3],
            domain_max: [1.0; 3],
            table,
        }
    }
}

/// Prepares `1 × 3 × 512 × 512` NCHW ImageNet-normalized float32 input for `SegFormer-B0`.
pub fn preprocess_segformer_512_nchw(frame: &DecodedFrame) -> Vec<f32> {
    const S: usize = 512;
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let mut out = vec![0.0f32; 3 * S * S];
    let plane = S * S;
    let sx_scale = if S > 1 { (sw - 1) as f32 / (S - 1) as f32 } else { 0.0 };
    let sy_scale = if S > 1 { (sh - 1) as f32 / (S - 1) as f32 } else { 0.0 };

    for y in 0..S {
        let sy = ((y as f32 * sy_scale).round() as usize).min(sh.saturating_sub(1));
        for x in 0..S {
            let sx = ((x as f32 * sx_scale).round() as usize).min(sw.saturating_sub(1));
            let off = (sy * sw + sx) * 4;
            let r = src[off + 2] as f32 * (1.0 / 255.0);
            let g = src[off + 1] as f32 * (1.0 / 255.0);
            let b = src[off] as f32 * (1.0 / 255.0);
            let idx = y * S + x;
            out[idx] = (r - MEAN[0]) / STD[0];
            out[plane + idx] = (g - MEAN[1]) / STD[1];
            out[2 * plane + idx] = (b - MEAN[2]) / STD[2];
        }
    }
    out
}

/// Prepares `1 × 256 × 256 × 3` NHWC `[0..1]` float32 input for `MediaPipe Selfie Multiclass`.
pub fn preprocess_selfie_256_nhwc(frame: &DecodedFrame) -> Vec<f32> {
    const S: usize = 256;
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let mut out = vec![0.0f32; S * S * 3];
    let sx_scale = if S > 1 { (sw - 1) as f32 / (S - 1) as f32 } else { 0.0 };
    let sy_scale = if S > 1 { (sh - 1) as f32 / (S - 1) as f32 } else { 0.0 };

    for y in 0..S {
        let sy = ((y as f32 * sy_scale).round() as usize).min(sh.saturating_sub(1));
        for x in 0..S {
            let sx = ((x as f32 * sx_scale).round() as usize).min(sw.saturating_sub(1));
            let off = (sy * sw + sx) * 4;
            let dst = (y * S + x) * 3;
            out[dst] = src[off + 2] as f32 * (1.0 / 255.0);
            out[dst + 1] = src[off + 1] as f32 * (1.0 / 255.0);
            out[dst + 2] = src[off] as f32 * (1.0 / 255.0);
        }
    }
    out
}

/// Prepares `1 × 3 × 256 × 256` NCHW `[0..1]` float32 input for `HuiZeng Image-Adaptive-3DLUT` classifier.
pub fn preprocess_fivek_256_nchw(frame: &DecodedFrame) -> Vec<f32> {
    const S: usize = 256;
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let mut out = vec![0.0f32; 3 * S * S];
    let plane = S * S;
    let sx_scale = if S > 1 { (sw - 1) as f32 / (S - 1) as f32 } else { 0.0 };
    let sy_scale = if S > 1 { (sh - 1) as f32 / (S - 1) as f32 } else { 0.0 };

    for y in 0..S {
        let sy = ((y as f32 * sy_scale).round() as usize).min(sh.saturating_sub(1));
        for x in 0..S {
            let sx = ((x as f32 * sx_scale).round() as usize).min(sw.saturating_sub(1));
            let off = (sy * sw + sx) * 4;
            let idx = y * S + x;
            out[idx] = src[off + 2] as f32 * (1.0 / 255.0);
            out[plane + idx] = src[off + 1] as f32 * (1.0 / 255.0);
            out[2 * plane + idx] = src[off] as f32 * (1.0 / 255.0);
        }
    }
    out
}

/// Light 3×3 separable box feathering on a small 128×128 mask plane so semantic transitions never
/// produce hard edges or ringing halos.
fn feather_mask(src: &[f32], w: usize, h: usize, passes: usize) -> Vec<f32> {
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0f32; w * h];
    for _ in 0..passes {
        for y in 0..h {
            let row = &cur[y * w..(y + 1) * w];
            let dst = &mut tmp[y * w..(y + 1) * w];
            for x in 0..w {
                let xm = x.saturating_sub(1);
                let xp = (x + 1).min(w - 1);
                dst[x] = 0.25 * row[xm] + 0.50 * row[x] + 0.25 * row[xp];
            }
        }
        for y in 0..h {
            let ym = y.saturating_sub(1);
            let yp = (y + 1).min(h - 1);
            for x in 0..w {
                cur[y * w + x] =
                    0.25 * tmp[ym * w + x] + 0.50 * tmp[y * w + x] + 0.25 * tmp[yp * w + x];
            }
        }
    }
    cur
}

/// Estimates source shadow high-ISO noise (`0.0` ultra-clean .. `1.0` noisy high-ISO) in <1ms.
fn estimate_source_noise_level(frame: &DecodedFrame) -> f32 {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 16 || h < 16 {
        return 0.0;
    }
    let step = (w.max(h) / 160).max(1);
    let src = frame.bgra_pixels.as_slice();
    let mut diffs = Vec::with_capacity(4096);
    for y in (1..h - 1).step_by(step) {
        for x in (1..w - 1).step_by(step) {
            let off = (y * w + x) * 4;
            let l_c = luma_rec709(
                src[off + 2] as f32 / 255.0,
                src[off + 1] as f32 / 255.0,
                src[off] as f32 / 255.0,
            );
            if l_c > 0.45 {
                continue; // focus on shadows/mid-shadows where ISO noise lives
            }
            let r_off = (y * w + x + 1) * 4;
            let b_off = ((y + 1) * w + x) * 4;
            let l_r = luma_rec709(
                src[r_off + 2] as f32 / 255.0,
                src[r_off + 1] as f32 / 255.0,
                src[r_off] as f32 / 255.0,
            );
            let l_b = luma_rec709(
                src[b_off + 2] as f32 / 255.0,
                src[b_off + 1] as f32 / 255.0,
                src[b_off] as f32 / 255.0,
            );
            // High-frequency laplacian proxy
            diffs.push((2.0 * l_c - l_r - l_b).abs());
        }
    }
    if diffs.len() < 32 {
        return 0.0;
    }
    diffs.sort_unstable_by(f32::total_cmp);
    // Lower-quartile gradient filters out real object edges and isolates flat-region sensor noise!
    let mad = diffs[diffs.len() * 35 / 100];
    ((mad - 0.008) / 0.045).clamp(0.0, 1.0)
}

/// Computes `night_score` (`0..1`) and `backlit_ev` using the frame + semantic masks.
fn compute_photometric_stats(
    frame: &DecodedFrame,
    mask_w: usize,
    mask_h: usize,
    person_mask: &[f32],
    sky_mask: &[f32],
    light_ratio: f32,
) -> (f32, f32) {
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let mut sum_y = 0.0f64;
    let mut dark_cnt = 0u32;
    let mut hot_spot_cnt = 0u32;
    let mut subj_y = 0.0f64;
    let mut subj_w = 0.0f64;
    let mut bg_y = 0.0f64;
    let mut bg_w = 0.0f64;
    let n = (mask_w * mask_h).max(1);

    for my in 0..mask_h {
        let sy = (my * sh / mask_h).min(sh.saturating_sub(1));
        for mx in 0..mask_w {
            let sx = (mx * sw / mask_w).min(sw.saturating_sub(1));
            let off = (sy * sw + sx) * 4;
            let yl = luma_rec709(
                srgb_u8_to_linear(src[off + 2]),
                srgb_u8_to_linear(src[off + 1]),
                srgb_u8_to_linear(src[off]),
            );
            let ys = luma_rec709(
                src[off + 2] as f32 / 255.0,
                src[off + 1] as f32 / 255.0,
                src[off] as f32 / 255.0,
            );
            sum_y += ys as f64;
            if ys < 0.16 {
                dark_cnt += 1;
            }
            if ys > 0.86 {
                hot_spot_cnt += 1;
            }
            let idx = my * mask_w + mx;
            let pw = person_mask[idx] as f64;
            let kw = sky_mask[idx] as f64;
            if pw > 0.25 {
                subj_y += yl as f64 * pw;
                subj_w += pw;
            }
            if kw > 0.25 {
                bg_y += yl as f64 * kw;
                bg_w += kw;
            }
        }
    }

    let mean_srgb = (sum_y / n as f64) as f32;
    let dark_ratio = dark_cnt as f32 / n as f32;
    let hot_ratio = hot_spot_cnt as f32 / n as f32;
    // Night scene: dark overall + either small bright practical lights or deep low key
    let night_score = (((0.34 - mean_srgb) / 0.22).clamp(0.0, 1.0) * 0.65
        + ((dark_ratio - 0.32) / 0.42).clamp(0.0, 1.0) * 0.35
        + (light_ratio * 2.5 + if hot_ratio > 0.004 && hot_ratio < 0.18 && dark_ratio > 0.38 { 0.22 } else { 0.0 }))
        .clamp(0.0, 1.0);

    let backlit_ev = if subj_w > 25.0 && bg_w > 25.0 {
        let s_avg = (subj_y / subj_w).max(0.005) as f32;
        let b_avg = (bg_y / bg_w).max(0.005) as f32;
        (b_avg / s_avg).log2().clamp(-2.0, 4.0)
    } else {
        0.0
    };

    (night_score, backlit_ev)
}

/// Detects pure-white studio / graphic cutout backdrops (where flat `R≈G≈B > 0.92` wraps BOTH the
/// top edge AND the lower left/right side margins) so SegFormer's outdoor-trained `ADE_SKY` class
/// never misclassifies a white studio wall or CG sheet as outdoor sky.
fn is_pure_white_studio_backdrop(frame: &DecodedFrame) -> bool {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 16 || h < 16 {
        return false;
    }
    let src = frame.bgra_pixels.as_slice();
    let is_flat_white = |x: usize, y: usize| -> bool {
        let off = (y * w + x) * 4;
        let r = src[off + 2] as f32 / 255.0;
        let g = src[off + 1] as f32 / 255.0;
        let b = src[off] as f32 / 255.0;
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        mn > 0.90 && (mx - mn) < 0.045
    };

    let mut top_w = 0u32;
    let mut top_n = 0u32;
    let x_step = (w / 24).max(1);
    for x in (0..w).step_by(x_step) {
        top_n += 1;
        if is_flat_white(x, (h / 32).min(h - 1)) {
            top_w += 1;
        }
    }

    let mut bot_w = 0u32;
    let mut bot_n = 0u32;
    let y_start = (h * 78) / 100;
    let y_step = ((h - y_start) / 8).max(1);
    let side_w = (w / 10).max(2);
    for y in (y_start..h).step_by(y_step) {
        for &x in &[2.min(w - 1), side_w.min(w - 1), w.saturating_sub(side_w + 1), w.saturating_sub(3)] {
            bot_n += 1;
            if is_flat_white(x, y) {
                bot_w += 1;
            }
        }
    }
    top_w as f32 / top_n.max(1) as f32 > 0.65 && bot_w as f32 / bot_n.max(1) as f32 > 0.55
}

/// Builds pixel-accurate `SemanticFilmMasks` directly from the live ONNX neural inference outputs
/// (`SegFormer-B0` 150×128×128 logits, `MediaPipe Selfie Multiclass` 256×256×6 logits, and optional
/// fused `FiveK` neural 3D LUT).
pub fn build_masks_from_neural_outputs(
    frame: &DecodedFrame,
    segformer_logits: Option<(&[f32], usize, usize, usize)>, // (data, classes=150, h=128, w=128)
    selfie_logits: Option<(&[f32], usize, usize, usize)>,    // (data, h=256, w=256, classes=6)
    fivek_pre_lut: Option<Arc<RgbCubeLut>>,
    engine_label: String,
    inference_ms: u32,
) -> SemanticFilmMasks {
    const MW: usize = 128;
    const MH: usize = 128;
    let n = MW * MH;

    let mut face_mask = vec![0.0f32; n];
    let mut skin_mask = vec![0.0f32; n];
    let mut person_mask = vec![0.0f32; n];
    let mut sky_mask = vec![0.0f32; n];
    let mut foliage_mask = vec![0.0f32; n];
    let mut light_mask = vec![0.0f32; n];

    let mut water_cnt = 0.0f32;
    let mut nature_earth_cnt = 0.0f32;
    let mut arch_cnt = 0.0f32;
    let mut food_cnt = 0.0f32;
    let mut pet_cnt = 0.0f32;
    let mut indoor_cnt = 0.0f32;
    let mut outdoor_cnt = 0.0f32;

    // 1. Decode SegFormer-B0 ADE20K 150-class semantic map
    if let Some((logits, classes, lh, lw)) = segformer_logits
        && classes >= 130
        && lh > 0
        && lw > 0
        && logits.len() >= classes * lh * lw
    {
        let plane = lh * lw;
        for my in 0..MH {
            let ly = (my * lh / MH).min(lh - 1);
            for mx in 0..MW {
                let lx = (mx * lw / MW).min(lw - 1);
                let sp = ly * lw + lx;
                let mut best_c = 0usize;
                let mut best_v = f32::NEG_INFINITY;
                for c in 0..classes {
                    let v = logits[c * plane + sp];
                    if v > best_v {
                        best_v = v;
                        best_c = c;
                    }
                }
                let idx = my * MW + mx;
                match best_c {
                    ADE_SKY => {
                        sky_mask[idx] = 1.0;
                        outdoor_cnt += 1.0;
                    }
                    ADE_PERSON => {
                        person_mask[idx] = 1.0;
                    }
                    ADE_TREE | ADE_GRASS | ADE_PLANT | ADE_FLOWER | ADE_PALM => {
                        foliage_mask[idx] = 1.0;
                        outdoor_cnt += 0.6;
                    }
                    ADE_EARTH | ADE_MOUNTAIN | ADE_FIELD | ADE_ROCK | ADE_SAND | ADE_HILL => {
                        nature_earth_cnt += 1.0;
                        outdoor_cnt += 0.7;
                    }
                    ADE_WATER | ADE_SEA | ADE_RIVER | ADE_LAKE => {
                        water_cnt += 1.0;
                        outdoor_cnt += 0.8;
                    }
                    ADE_BUILDING | ADE_ROAD | ADE_SIDEWALK | ADE_CAR | ADE_HOUSE
                    | ADE_SKYSCRAPER | ADE_BRIDGE => {
                        arch_cnt += 1.0;
                        outdoor_cnt += 0.5;
                    }
                    ADE_LAMP | ADE_LIGHT | ADE_STREETLIGHT | ADE_CHANDELIER | ADE_SIGNBOARD => {
                        light_mask[idx] = 1.0;
                    }
                    ADE_WINDOW => {
                        light_mask[idx] = 0.45;
                        arch_cnt += 0.3;
                    }
                    ADE_FOOD | ADE_PLATE | ADE_GLASS => {
                        food_cnt += 1.0;
                        indoor_cnt += 0.5;
                    }
                    ADE_ANIMAL => {
                        pet_cnt += 1.0;
                    }
                    ADE_WALL | ADE_FLOOR | ADE_CEILING | ADE_BED | ADE_TABLE | ADE_CHAIR
                    | ADE_SOFA => {
                        indoor_cnt += 1.0;
                    }
                    _ => {}
                }
            }
        }
    }

    // 2. Decode MediaPipe Selfie Multiclass (256×256×6 NHWC: 0=bg, 1=hair, 2=body_skin, 3=face_skin, 4=clothes, 5=other)
    if let Some((logits, sh, sw, classes)) = selfie_logits
        && classes >= 6
        && sh > 0
        && sw > 0
        && logits.len() >= sh * sw * classes
    {
        for my in 0..MH {
            let sy = (my * sh / MH).min(sh - 1);
            for mx in 0..MW {
                let sx = (mx * sw / MW).min(sw - 1);
                let base = (sy * sw + sx) * classes;
                // Softmax over the 6 classes (handles both raw logits and pre-softmax probs safely)
                let mut mx_v = f32::NEG_INFINITY;
                for c in 0..6 {
                    mx_v = mx_v.max(logits[base + c]);
                }
                let mut exps = [0.0f32; 6];
                let mut sum = 0.0f32;
                for c in 0..6 {
                    let e = (logits[base + c] - mx_v).exp();
                    exps[c] = e;
                    sum += e;
                }
                let inv = 1.0 / sum.max(1e-6);
                let p_hair = exps[1] * inv;
                let p_body = exps[2] * inv;
                let p_face = exps[3] * inv;
                let p_cloth = exps[4] * inv;

                let idx = my * MW + mx;
                let skin_p = (p_face + 0.78 * p_body).clamp(0.0, 1.0);
                face_mask[idx] = p_face.clamp(0.0, 1.0);
                skin_mask[idx] = skin_p;
                let mp_person = (p_face + p_body + p_hair + p_cloth).clamp(0.0, 1.0);
                person_mask[idx] = person_mask[idx].max(mp_person);
            }
        }
    } else {
        // If only SegFormer ran without Selfie Multiclass, restrict skin mask strictly inside `person_mask`!
        let sw = frame.width as usize;
        let sh = frame.height as usize;
        let src = frame.bgra_pixels.as_slice();
        for my in 0..MH {
            let sy = (my * sh / MH).min(sh.saturating_sub(1));
            for mx in 0..MW {
                let idx = my * MW + mx;
                if person_mask[idx] < 0.2 {
                    continue;
                }
                let sx = (mx * sw / MW).min(sw.saturating_sub(1));
                let off = (sy * sw + sx) * 4;
                let lab = linear_srgb_to_oklab([
                    srgb_u8_to_linear(src[off + 2]),
                    srgb_u8_to_linear(src[off + 1]),
                    srgb_u8_to_linear(src[off]),
                ]);
                let ch = lab[1].hypot(lab[2]);
                let hue = lab[2].atan2(lab[1]);
                let mut d = (hue - 0.80).abs();
                if d > std::f32::consts::PI {
                    d = 2.0 * std::f32::consts::PI - d;
                }
                if d < 0.45 && ch > 0.02 && ch < 0.17 && lab[0] > 0.25 {
                    skin_mask[idx] = person_mask[idx];
                    face_mask[idx] = person_mask[idx] * 0.85;
                }
            }
        }
    }

    // Reject false ADE_SKY predictions on pure-white studio / graphic cutout backdrops:
    // outdoor sky never wraps pure flat white around the lower left/right edges of a frame!
    if is_pure_white_studio_backdrop(frame) {
        sky_mask.fill(0.0);
    }

    // Soft-feather all masks so edits blend optically with zero seam artifacts
    let face_mask = feather_mask(&face_mask, MW, MH, 2);
    let skin_mask = feather_mask(&skin_mask, MW, MH, 2);
    let person_mask = feather_mask(&person_mask, MW, MH, 2);
    let sky_mask = feather_mask(&sky_mask, MW, MH, 2);
    let foliage_mask = feather_mask(&foliage_mask, MW, MH, 2);
    let light_mask = feather_mask(&light_mask, MW, MH, 2);

    let inv_n = 1.0 / n as f32;
    let face_ratio = face_mask.iter().sum::<f32>() * inv_n;
    let skin_ratio = skin_mask.iter().sum::<f32>() * inv_n;
    let person_ratio = person_mask.iter().sum::<f32>() * inv_n;
    let sky_ratio = sky_mask.iter().sum::<f32>() * inv_n;
    let foliage_ratio = foliage_mask.iter().sum::<f32>() * inv_n;
    let light_source_ratio = light_mask.iter().sum::<f32>() * inv_n;
    let water_ratio = water_cnt * inv_n;
    let nature_earth_ratio = nature_earth_cnt * inv_n;
    let architecture_ratio = arch_cnt * inv_n;
    let food_ratio = food_cnt * inv_n;
    let pet_ratio = pet_cnt * inv_n;
    let indoor_score = (indoor_cnt / (indoor_cnt + outdoor_cnt + 1.0)).clamp(0.0, 1.0);
    let (night_score, backlit_ev) =
        compute_photometric_stats(frame, MW, MH, &person_mask, &sky_mask, light_source_ratio);
    let source_noise_level = estimate_source_noise_level(frame);
    let (fivek_ev_delta, fivek_contrast_delta, fivek_warmth_delta, fivek_chroma_delta) =
        fivek_pre_lut
            .as_deref()
            .map(|lut| distill_fivek_lut_deltas(frame, lut))
            .unwrap_or((0.0, 0.0, 0.0, 0.0));

    // Build optical Halation gate:
    // - Bright daytime sky is heavily suppressed (0.06) so clouds never pick up red fringes!
    // - Real night lamps / neon signs / windows get boosted (1.0..1.35) for authentic CineStill glow!
    let sky_suppression = (1.0 - night_score * 0.7).clamp(0.25, 1.0);
    let mut halation_gate = vec![1.0f32; n];
    for i in 0..n {
        let g = (1.0 - sky_mask[i] * 0.94 * sky_suppression) * (1.0 + light_mask[i] * 0.45);
        halation_gate[i] = g.clamp(0.05, 1.45);
    }

    let has_fivek = fivek_pre_lut.is_some();
    let mut stats = SemanticSceneStats {
        face_ratio,
        skin_ratio,
        person_ratio,
        sky_ratio,
        foliage_ratio,
        water_ratio,
        nature_earth_ratio,
        architecture_ratio,
        food_ratio,
        pet_ratio,
        light_source_ratio,
        indoor_score,
        night_score,
        backlit_ev,
        source_noise_level,
        fivek_ev_delta,
        fivek_contrast_delta,
        fivek_warmth_delta,
        fivek_chroma_delta,
        theme: MasterSceneTheme::Everyday,
        engine_label,
        inference_ms,
        used_neural_models: segformer_logits.is_some()
            || selfie_logits.is_some()
            || has_fivek,
        has_depth_model: false,
        has_modnet_matte: false,
        has_retinex_field: false,
        has_nima_judge: false,
        nima_score: None,
    };
    stats.theme = classify_master_theme(&stats);

    SemanticFilmMasks {
        width: MW as u32,
        height: MH as u32,
        face_mask,
        skin_mask,
        person_mask,
        sky_mask,
        foliage_mask,
        halation_gate,
        fivek_pre_lut,
        depth_field: None,
        subject_matte: None,
        retinex_gain: None,
        stats,
    }
}

/// Fast (<4ms) pure-Rust fallback semantic mask builder when local ONNX models are not installed yet.
pub fn build_fallback_heuristic_masks(frame: &DecodedFrame) -> SemanticFilmMasks {
    const MW: usize = 96;
    const MH: usize = 96;
    let n = MW * MH;
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();

    let mut skin_mask = vec![0.0f32; n];
    let mut person_mask = vec![0.0f32; n];
    let mut sky_mask = vec![0.0f32; n];
    let mut foliage_mask = vec![0.0f32; n];
    let mut light_mask = vec![0.0f32; n];

    for my in 0..MH {
        let ny = my as f32 / MH as f32;
        let sy = (my * sh / MH).min(sh.saturating_sub(1));
        for mx in 0..MW {
            let sx = (mx * sw / MW).min(sw.saturating_sub(1));
            let off = (sy * sw + sx) * 4;
            let r = src[off + 2] as f32 / 255.0;
            let g = src[off + 1] as f32 / 255.0;
            let b = src[off] as f32 / 255.0;
            let mx_c = r.max(g).max(b);
            let mn_c = r.min(g).min(b);
            let delta = mx_c - mn_c;
            let sat = if mx_c > 1e-5 { delta / mx_c } else { 0.0 };
            let sy_luma = luma_rec709(r, g, b);
            let idx = my * MW + mx;

            if delta > 0.035 && sy_luma > 0.15 {
                let hue = if (mx_c - r).abs() < 1e-6 {
                    60.0 * (((g - b) / delta).rem_euclid(6.0))
                } else if (mx_c - g).abs() < 1e-6 {
                    60.0 * (((b - r) / delta) + 2.0)
                } else {
                    60.0 * (((r - g) / delta) + 4.0)
                }
                .rem_euclid(360.0);

                // Conservative skin hue in center/mid frame
                if (8.0..=40.0).contains(&hue) && (0.14..=0.58).contains(&sat) && sy_luma > 0.28 && sy_luma < 0.88 {
                    skin_mask[idx] = 0.72;
                    person_mask[idx] = 0.65;
                }
                // Upper-half sky (blue/cyan or bright overcast cloud band)
                if ny < 0.52 && (185.0..=245.0).contains(&hue) && sat > 0.10 && sy_luma > 0.36 {
                    sky_mask[idx] = 0.85;
                }
                if (72.0..=158.0).contains(&hue) && sat > 0.15 {
                    foliage_mask[idx] = 0.80;
                }
            } else if ny < 0.42 && sy_luma > 0.78 && sat < 0.12 {
                // Bright overcast sky clouds in upper frame (suppress daytime halation!)
                sky_mask[idx] = 0.75;
            }
            if sy_luma > 0.88 && ny > 0.15 {
                light_mask[idx] = 0.45;
            }
        }
    }

    let skin_mask = feather_mask(&skin_mask, MW, MH, 2);
    let person_mask = feather_mask(&person_mask, MW, MH, 2);
    let sky_mask = feather_mask(&sky_mask, MW, MH, 2);
    let foliage_mask = feather_mask(&foliage_mask, MW, MH, 2);
    let light_mask = feather_mask(&light_mask, MW, MH, 1);

    let inv_n = 1.0 / n as f32;
    let light_ratio = light_mask.iter().sum::<f32>() * inv_n;
    let (night_score, backlit_ev) =
        compute_photometric_stats(frame, MW, MH, &person_mask, &sky_mask, light_ratio);
    let source_noise_level = estimate_source_noise_level(frame);
    let feats = extract_content_features(frame);

    let sky_supp = (1.0 - night_score * 0.7).clamp(0.25, 1.0);
    let halation_gate: Vec<f32> = (0..n)
        .map(|i| ((1.0 - sky_mask[i] * 0.90 * sky_supp) * (1.0 + light_mask[i] * 0.30)).clamp(0.08, 1.35))
        .collect();

    let mut stats = SemanticSceneStats {
        face_ratio: feats.skin_ratio * 0.65,
        skin_ratio: feats.skin_ratio,
        person_ratio: feats.skin_ratio * 2.2,
        sky_ratio: feats.sky_ratio,
        foliage_ratio: feats.foliage_ratio,
        water_ratio: 0.0,
        nature_earth_ratio: 0.0,
        architecture_ratio: (1.0 - feats.sky_ratio - feats.foliage_ratio - feats.skin_ratio)
            .clamp(0.0, 1.0)
            * 0.4,
        food_ratio: 0.0,
        pet_ratio: 0.0,
        light_source_ratio: light_ratio,
        indoor_score: if feats.sky_ratio < 0.03 { 0.55 } else { 0.1 },
        night_score,
        backlit_ev: backlit_ev.max(feats.backlit_score * 1.8),
        source_noise_level,
        fivek_ev_delta: 0.0,
        fivek_contrast_delta: 0.0,
        fivek_warmth_delta: 0.0,
        fivek_chroma_delta: 0.0,
        theme: MasterSceneTheme::Everyday,
        engine_label: "纯 Rust 本地引擎".to_string(),
        inference_ms: 3,
        used_neural_models: false,
        has_depth_model: false,
        has_modnet_matte: false,
        has_retinex_field: false,
        has_nima_judge: false,
        nima_score: None,
    };
    stats.theme = classify_master_theme(&stats);

    SemanticFilmMasks {
        width: MW as u32,
        height: MH as u32,
        face_mask: skin_mask.clone(),
        skin_mask,
        person_mask,
        sky_mask,
        foliage_mask,
        halation_gate,
        fivek_pre_lut: None,
        depth_field: None,
        subject_matte: None,
        retinex_gain: None,
        stats,
    }
}

fn classify_master_theme(s: &SemanticSceneStats) -> MasterSceneTheme {
    let is_portrait = s.face_ratio > 0.022 || s.person_ratio > 0.14 || s.skin_ratio > 0.055;
    if s.night_score > 0.46 {
        return MasterSceneTheme::NightNeon;
    }
    if is_portrait && s.backlit_ev > 0.80 {
        return MasterSceneTheme::BacklitPortrait;
    }
    if is_portrait {
        return MasterSceneTheme::Portrait;
    }
    if s.food_ratio > 0.05 {
        return MasterSceneTheme::FoodStillLife;
    }
    if (s.sky_ratio + s.foliage_ratio + s.water_ratio + s.nature_earth_ratio) > 0.28 {
        return MasterSceneTheme::Landscape;
    }
    if s.architecture_ratio > 0.22 {
        return MasterSceneTheme::StreetArchitecture;
    }
    if s.indoor_score > 0.58 {
        return MasterSceneTheme::IndoorCafe;
    }
    MasterSceneTheme::Everyday
}

/// Distills exposure, contrast, warmth, and chroma deltas from the NPU-predicted FiveK 3D LUT
/// over a tiny 48×48 grid (<0.2ms) so white-box sliders inherit real neural aesthetic guidance.
fn distill_fivek_lut_deltas(frame: &DecodedFrame, lut: &RgbCubeLut) -> (f32, f32, f32, f32) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 4 || h < 4 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let src = frame.bgra_pixels.as_slice();
    const G: usize = 48;
    let mut in_l = Vec::with_capacity(G * G);
    let mut out_l = Vec::with_capacity(G * G);
    let mut sum_db = 0.0f64;
    let mut sum_dc = 0.0f64;
    let mut cnt = 0.0f64;

    for gy in 0..G {
        let sy = (gy * h / G).min(h - 1);
        for gx in 0..G {
            let sx = (gx * w / G).min(w - 1);
            let off = (sy * w + sx) * 4;
            let s_in = [
                src[off + 2] as f32 / 255.0,
                src[off + 1] as f32 / 255.0,
                src[off] as f32 / 255.0,
            ];
            let s_out = lut.sample_srgb(s_in);
            let lab_in = linear_srgb_to_oklab([
                srgb_to_linear_f32(s_in[0]),
                srgb_to_linear_f32(s_in[1]),
                srgb_to_linear_f32(s_in[2]),
            ]);
            let lab_out = linear_srgb_to_oklab([
                srgb_to_linear_f32(s_out[0]),
                srgb_to_linear_f32(s_out[1]),
                srgb_to_linear_f32(s_out[2]),
            ]);
            in_l.push(lab_in[0]);
            out_l.push(lab_out[0]);
            sum_db += (lab_out[2] - lab_in[2]) as f64;
            sum_dc += (lab_out[1].hypot(lab_out[2]) - lab_in[1].hypot(lab_in[2])) as f64;
            cnt += 1.0;
        }
    }
    in_l.sort_unstable_by(f32::total_cmp);
    out_l.sort_unstable_by(f32::total_cmp);
    let p = |arr: &[f32], q: f32| arr[((arr.len() - 1) as f32 * q).round() as usize];
    let ev_delta = ((p(&out_l, 0.50) - p(&in_l, 0.50)) * 2.4).clamp(-0.55, 0.55);
    let in_span = (p(&in_l, 0.90) - p(&in_l, 0.10)).max(0.08);
    let out_span = p(&out_l, 0.90) - p(&out_l, 0.10);
    let contrast_delta = (((out_span - in_span) / in_span) * 35.0).clamp(-16.0, 18.0);
    let warmth_delta = ((sum_db / cnt.max(1.0)) as f32 * 260.0).clamp(-14.0, 14.0);
    let chroma_delta = ((sum_dc / cnt.max(1.0)) as f32 * 420.0).clamp(-14.0, 18.0);
    (ev_delta, contrast_delta, warmth_delta, chroma_delta)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MasterStyleFamily {
    PortraitCreamy,
    AiryPastel,
    CinemaMood,
    StreetDocumentary,
    VividLandscape,
    WarmNostalgia,
    Monochrome,
}

fn stock_style_family(stock_id: &str) -> MasterStyleFamily {
    match stock_id {
        "kodak-portra-400" | "ricoh-gr-negative" => MasterStyleFamily::PortraitCreamy,
        "fuji-pro-400h" | "pentax-harubeni" => MasterStyleFamily::AiryPastel,
        "kodak-2383" | "cinestill-800t" | "fuji-eterna-500t" => MasterStyleFamily::CinemaMood,
        "fuji-classic-chrome" | "ricoh-gr-positive" | "leica-m9-ccd" => {
            MasterStyleFamily::StreetDocumentary
        }
        "fuji-velvia-100" | "kodak-ektar-100" | "kodak-aerocolor-iv" => {
            MasterStyleFamily::VividLandscape
        }
        "fuji-classic-neg" | "kodak-gold-200" | "kodak-kodachrome-64" => {
            MasterStyleFamily::WarmNostalgia
        }
        _ => MasterStyleFamily::Monochrome,
    }
}

fn stock_master_badge(stock_id: &str, theme: MasterSceneTheme) -> &'static str {
    match stock_id {
        "kodak-portra-400" => match theme {
            MasterSceneTheme::BacklitPortrait => "逆光奶油",
            MasterSceneTheme::Portrait => "通透人像",
            _ => "柔和暖调",
        },
        "fuji-pro-400h" => "日系空气",
        "kodak-2383" => "电影青橙",
        "cinestill-800t" => "霓虹红晕",
        "fuji-classic-neg" => "复古负片",
        "fuji-classic-chrome" => "纪实青灰",
        "fuji-velvia-100" => "浓郁风光",
        "kodak-ektar-100" => "晴空鲜锐",
        "kodak-aerocolor-iv" => "暖红晴空",
        "leica-m9-ccd" => "德味 CCD",
        "ricoh-gr-positive" => "扫街正片",
        "ricoh-gr-negative" => "松弛负片",
        "kodak-gold-200" => "暖阳胶片",
        "fuji-eterna-500t" => "柔调电影",
        "pentax-harubeni" => "春日樱粉",
        "kodak-kodachrome-64" => "传奇反转",
        _ => "银盐黑白",
    }
}

fn rank_all_film_stocks(m: &SemanticFilmMasks) -> Vec<(FilmRecommendation, MasterStyleFamily)> {
    let s = &m.stats;
    let quality = (1.0 - 0.35 * s.source_noise_level - 0.20 * s.night_score).clamp(0.55, 1.0);
    let mut scored: Vec<(FilmRecommendation, MasterStyleFamily)> = BUILTIN_FILM_STOCKS
        .iter()
        .map(|stock| {
            let (score, reason) = score_stock_for_scene(stock, s);
            (
                FilmRecommendation {
                    stock_id: stock.id,
                    master_badge: stock_master_badge(stock.id, s.theme),
                    score: score * quality,
                    reason,
                },
                stock_style_family(stock.id),
            )
        })
        .collect();
    scored.sort_by(|a, b| b.0.score.total_cmp(&a.0.score));
    scored
}

/// Recommends the Top-3 diverse, theme-matched **「AI 大师滤镜」** candidates for the active photo
/// using NPU semantic masks (or fast Rust heuristic fallback). Enforces style-family diversity so
/// the 3 Master Filters always give 3 genuinely distinct aesthetic directions!
pub fn recommend_film_stocks(
    frame: &DecodedFrame,
    masks: Option<&SemanticFilmMasks>,
) -> Vec<FilmRecommendation> {
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let scored = rank_all_film_stocks(m);

    // Prefer distinct families only when their score is close to the best candidate.  Diversity
    // must not force a visibly worse filter into the Top-3.
    let mut picked: Vec<FilmRecommendation> = Vec::with_capacity(3);
    let mut used_families: Vec<MasterStyleFamily> = Vec::with_capacity(3);
    let best_score = scored.first().map(|x| x.0.score).unwrap_or(0.0);
    for (rec, fam) in &scored {
        if picked.len() >= 3 {
            break;
        }
        if !used_families.contains(fam) && rec.score + 0.22 >= best_score {
            used_families.push(*fam);
            picked.push(rec.clone());
        }
    }
    if picked.len() < 3 {
        for (rec, _) in scored {
            if picked.len() >= 3 {
                break;
            }
            if !picked.iter().any(|p| p.stock_id == rec.stock_id) {
                picked.push(rec);
            }
        }
    }
    picked
}

/// Builds the full Top-3 **「AI 大师滤镜」** presets with NPU-guided post-film closed-loop
/// basic, tone, HSL, detail, and optical finishing already solved and ready for 0ms instant apply.
pub fn build_ai_master_presets(
    frame: &DecodedFrame,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
) -> Vec<MasterFilmPreset> {
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let recs = recommend_film_stocks(frame, Some(m));
    let proxy = downsample_frame_for_drag(frame, 192);
    recs.into_iter()
        .map(|rec| {
            let adapted = solve_master_film_closed_loop(&proxy, rec.stock_id, m, ctx);
            MasterFilmPreset {
                stock_id: rec.stock_id,
                master_badge: rec.master_badge,
                score: rec.score,
                reason: rec.reason,
                params: adapted.params,
                diagnosis: adapted.diagnosis,
                used_tools: adapted.used_tools,
                tune_tags: adapted.tune_tags,
                summary: adapted.summary,
                nima_score: adapted.nima_score,
            }
        })
        .collect()
}

/// Refines a solved `FilmAdaptResult` using a live NPU/GPU `NIMA MobileNetV2` batch-8 aesthetic
/// evaluator closure (`&[f32]` of `[8, 3, 224, 224]` -> `Option<Vec<f32>>` of `[8, 10]`).
pub fn refine_params_with_nima<F>(
    proxy_224: &DecodedFrame,
    mut result: FilmAdaptResult,
    masks: &SemanticFilmMasks,
    mut eval_nima_batch: F,
) -> FilmAdaptResult
where
    F: FnMut(&[f32]) -> Option<Vec<f32>>,
{
    let is_night = masks.stats.night_score > 0.46;
    let has_depth = masks.depth_field.is_some();
    let has_retinex = masks.retinex_gain.is_some();
    let candidates = build_nima_candidates(&result.params, is_night, has_depth, has_retinex);
    let (batch_tensor, penalties) =
        render_nima_batch_tensor(proxy_224, &candidates, Some(masks));
    if let Some(raw_out) = eval_nima_batch(&batch_tensor) {
        let scores = decode_nima_scores(&raw_out, NIMA_BATCH_SIZE);
        let (winner, winner_score, _gain) =
            select_best_nima_candidate(candidates, &scores, &penalties);
        result.params = winner;
        result.used_tools = collect_invoked_tools(&result.params);
        result.nima_score = Some(winner_score);
    }
    result
}

/// Builds Top-3 **「AI 大师滤镜」** presets AND upgrades every preset through the 3ms NPU
/// `NIMA MobileNetV2` 8-candidate aesthetic closed-loop judge when `eval_nima_batch` is provided!
pub fn build_ai_master_presets_with_nima<F>(
    frame: &DecodedFrame,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
    mut eval_nima_batch: F,
) -> Vec<MasterFilmPreset>
where
    F: FnMut(&[f32]) -> Option<Vec<f32>>,
{
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    // Evaluate every built-in stock before choosing the final three. The previous path only
    // sent the heuristic Top-3 through NIMA, so a visually better stock could never recover
    // from an early scene-classification mistake.
    let recs = rank_all_film_stocks(m)
        .into_iter()
        .map(|(rec, _)| rec)
        .collect::<Vec<_>>();
    let proxy = downsample_frame_for_drag(frame, 224);
    let mut presets = recs
        .into_iter()
        .map(|rec| {
            let base = solve_master_film_closed_loop(&proxy, rec.stock_id, m, ctx);
            let adapted = refine_params_with_nima(&proxy, base, m, &mut eval_nima_batch);
            MasterFilmPreset {
                stock_id: rec.stock_id,
                master_badge: rec.master_badge,
                score: rec.score,
                reason: rec.reason,
                params: adapted.params,
                diagnosis: adapted.diagnosis,
                used_tools: adapted.used_tools,
                tune_tags: adapted.tune_tags,
                summary: adapted.summary,
                nima_score: adapted.nima_score,
            }
        })
        .collect::<Vec<_>>();
    let min_heuristic = presets
        .iter()
        .map(|p| p.score)
        .min_by(f32::total_cmp)
        .unwrap_or(0.0);
    let max_heuristic = presets
        .iter()
        .map(|p| p.score)
        .max_by(f32::total_cmp)
        .unwrap_or(1.0);
    let inv_span = 1.0 / (max_heuristic - min_heuristic).max(1e-5);
    let color_scene = m.stats.skin_ratio
        + m.stats.sky_ratio
        + m.stats.foliage_ratio
        + m.stats.light_source_ratio
        > 0.045;
    let selection_score = |preset: &MasterFilmPreset| {
        let heuristic = ((preset.score - min_heuristic) * inv_span).clamp(0.0, 1.0);
        let nima = preset
            .nima_score
            .filter(|v| v.is_finite())
            .map(|v| ((v - 1.0) / 9.0).clamp(0.0, 1.0))
            .unwrap_or(0.5);
        let mono_penalty = if color_scene
            && find_builtin_film(preset.stock_id).is_some_and(|stock| stock.is_monochrome)
        {
            0.18
        } else {
            0.0
        };
        heuristic * 0.75 + nima * 0.25 - mono_penalty
    };
    presets.sort_by(|a, b| {
        selection_score(b)
            .total_cmp(&selection_score(a))
            .then_with(|| b.score.total_cmp(&a.score))
    });
    presets.truncate(3);
    presets
}

/// Builds **「AI 自然精修（无滤镜）」** AND runs the 3ms NPU `NIMA` 8-candidate aesthetic judge!
pub fn build_ai_natural_retouch_params_with_nima<F>(
    frame: &DecodedFrame,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
    eval_nima_batch: F,
) -> FilmAdaptResult
where
    F: FnMut(&[f32]) -> Option<Vec<f32>>,
{
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let base = build_ai_natural_retouch_params(frame, Some(m), ctx);
    let proxy = downsample_frame_for_drag(frame, 224);
    refine_params_with_nima(&proxy, base, m, eval_nima_batch)
}

/// Path 2: **「保留当前滤镜 + 叠加自然精修（两者都保存）」**!
/// Keeps the user's EXACT active filter (`film_id`, `film_strength`, `film_grain`, `film_grain_size`,
/// `film_halation`, `film_bloom`, `film_skin_protect`, `film_ai_adapt`, `enabled_film`) PLUS
/// any user-set `depth_blur` / `depth_focus` / `ai_denoise` untouched, while running full
/// post-film closed-loop natural retouching (exposure, contrast, highlights, shadows, whites,
/// blacks, WB, natural curve, 8-ch HSL, vibrance, clarity, dehaze, sharpen, 3D depth relight,
/// Retinexformer) ON TOP of that active filter so BOTH the filter and natural retouch harmonize!
pub fn build_ai_natural_retouch_preserving_film(
    frame: &DecodedFrame,
    current_params: &AdjustmentParams,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
) -> FilmAdaptResult {
    let cur = current_params.clamped();
    if !cur.has_active_film_lut() {
        let mut res = build_ai_natural_retouch_params(frame, masks, ctx);
        res.params.depth_blur = cur.depth_blur;
        res.params.depth_focus = cur.depth_focus;
        res.params.ai_denoise = cur.ai_denoise;
        res.params = res.params.clamped();
        res.used_tools = collect_invoked_tools(&res.params);
        return res;
    }

    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let s = &m.stats;
    let proxy = downsample_frame_for_drag(frame, 192);
    let is_mono = find_builtin_film(&cur.film_id).is_some_and(|meta| meta.is_monochrome);
    let is_night = s.night_score > 0.46;

    // Seed with the user's EXACT locked filter + optics + bokeh/denoise (NEVER overwritten!)
    let mut params = AdjustmentParams {
        film_id: cur.film_id.clone(),
        enabled_film: true,
        film_strength: cur.film_strength,
        film_ai_adapt: cur.film_ai_adapt,
        film_skin_protect: cur.film_skin_protect,
        film_grain: cur.film_grain,
        film_grain_size: cur.film_grain_size,
        film_halation: cur.film_halation,
        film_bloom: cur.film_bloom,
        depth_blur: cur.depth_blur,
        depth_focus: cur.depth_focus,
        depth_natural_edge: cur.depth_natural_edge,
        ai_denoise: cur.ai_denoise,
        enabled_ai_spatial: true,
        ..Default::default()
    };

    // Natural gentle S-curve + backlit HDR fusion + 3D depth relight + Retinexformer
    *params.tone_curve.channel_mut(CurveChannel::Luma) = vec![
        CurvePoint::new(0.0, 0.004),
        CurvePoint::new(0.25, 0.238),
        CurvePoint::new(0.50, 0.504),
        CurvePoint::new(0.76, 0.774),
        CurvePoint::new(1.0, 0.996),
    ];
    if !is_night && s.backlit_ev > 0.92 {
        params.local_tone_fusion =
            (((s.backlit_ev - 0.85) * 0.25).clamp(0.15, 0.34) * 20.0).round() / 20.0;
    }
    if let Some(df) = m.depth_field.as_deref()
        && df.depth_contrast > 0.18
    {
        params.depth_relight = (14.0 * (df.depth_contrast / 0.35).clamp(0.6, 1.2))
            .clamp(6.0, 20.0)
            .round();
    }
    if let Some(rf) = m.retinex_gain.as_deref()
        && rf.mean_gain > 1.06
    {
        params.neural_relight = ((rf.mean_gain - 1.0) * 75.0).clamp(12.0, 36.0).round();
    }

    // Gentle classical + FiveK initial seed
    if let Ok(auto_rep) = auto_adjust(&proxy, ctx) {
        let mut init_ev = auto_rep.params.exposure * 0.52 + s.fivek_ev_delta * 0.32;
        if is_night {
            init_ev = init_ev.clamp(-0.30, 0.25);
        }
        params.exposure = init_ev.clamp(-1.15, 1.15);
        if !is_mono {
            params.temperature =
                (auto_rep.params.temperature * 0.50 + s.fivek_warmth_delta * 0.25).clamp(-32.0, 32.0);
            params.tint = (auto_rep.params.tint * 0.45).clamp(-18.0, 18.0);
        }
        params.highlights = (auto_rep.params.highlights * 0.55).clamp(-58.0, 20.0);
        params.shadows = (auto_rep.params.shadows * 0.52).clamp(-18.0, 52.0);
        params.dehaze = (auto_rep.params.dehaze * 0.50).clamp(0.0, 22.0);
        params.contrast = (s.fivek_contrast_delta * 0.32).clamp(-10.0, 14.0);
    }
    if s.face_ratio > 0.018 || s.skin_ratio > 0.04 {
        params.clarity = 3.0;
        params.sharpen = (10.0 * (1.0 - s.source_noise_level * 0.45)).round();
    } else {
        params.clarity = 10.0;
        params.sharpen = (14.0 * (1.0 - s.source_noise_level * 0.5)).round();
    }

    // Two-pass closed-loop natural retouch measured AFTER the user's EXACT active filter!
    let target = master_target_for(&cur.film_id, s);
    for pass in 0..2 {
        let gain = if pass == 0 { 0.72 } else { 0.45 };
        let rendered = apply_adjustments_with_context(
            &proxy,
            &params,
            RenderQuality::Preview,
            Some(m),
            None,
        )
        .unwrap_or_else(|_| proxy.clone());
        let pm = measure_post_film_metrics(&rendered, m);

        let global_err = target.mid_luma - pm.p50;
        let subj_err = if pm.has_face {
            (target.face_l - pm.face_l) * 0.68 + global_err * 0.32
        } else if pm.has_person {
            (target.face_l - 0.04 - pm.person_l) * 0.52 + global_err * 0.48
        } else {
            global_err
        };
        let mut d_ev = (subj_err * 2.0 * gain).clamp(-0.60, 0.65);
        if is_night {
            d_ev = d_ev.clamp(-0.28, 0.22);
        }
        if d_ev > 0.08 && (pm.p98 > 0.955 || pm.highlight_clip_ratio > 0.012) {
            let shift = (d_ev * 55.0).clamp(0.0, 30.0);
            params.shadows = (params.shadows + shift).clamp(-25.0, 68.0);
            params.highlights = (params.highlights - shift * 0.55).clamp(-72.0, 20.0);
            d_ev *= 0.38;
        }
        params.exposure = (params.exposure + d_ev).clamp(-1.30, 1.30);

        if pm.p98 > 0.955 || pm.highlight_clip_ratio > 0.014 {
            let pull = ((pm.p98 - 0.945).max(0.0) * 240.0 * gain + pm.highlight_clip_ratio * 200.0 * gain)
                .clamp(4.0, 34.0);
            params.highlights = (params.highlights - pull).clamp(-74.0, 20.0);
        } else if !is_night && pm.p92 < 0.74 {
            params.whites = (params.whites + ((0.78 - pm.p92) * 95.0 * gain).clamp(0.0, 22.0))
                .clamp(-24.0, 30.0);
        }

        let black_err = target.black_p03 - pm.p03;
        if !is_night && (black_err > 0.010 || pm.shadow_crush_ratio > 0.055) {
            let lift = (black_err * 280.0 * gain).clamp(0.0, 22.0);
            params.blacks = (params.blacks + lift * 0.6).clamp(-28.0, 28.0);
            params.shadows = (params.shadows + lift * 0.7).clamp(-25.0, 68.0);
        } else if black_err < -0.022 && pm.p08 > 0.12 {
            params.blacks = (params.blacks - ((-black_err) * 240.0 * gain).clamp(4.0, 22.0))
                .clamp(-30.0, 24.0);
        }

        let span_err = target.span_92_08 - (pm.p92 - pm.p08).max(0.05);
        if span_err.abs() > 0.04 {
            params.contrast =
                (params.contrast + (span_err * 88.0 * gain).clamp(-14.0, 20.0)).clamp(-22.0, 28.0);
        }

        if !is_mono {
            if pm.has_face && pm.face_l < target.face_l - 0.03 {
                params.hsl.orange.luminance =
                    (params.hsl.orange.luminance + 6.0 * gain).clamp(-8.0, 16.0);
            }
            if pm.has_sky && !is_night && pm.sky_p90 > 0.74 && pm.sky_blue_ratio > 0.22 {
                params.hsl.blue.luminance = (params.hsl.blue.luminance - 7.0 * gain).clamp(-20.0, 8.0);
                params.hsl.blue.saturation = (params.hsl.blue.saturation + 5.5 * gain).clamp(-8.0, 16.0);
            }
            let chroma_err = target.chroma_p85 - pm.chroma_p85;
            if chroma_err.abs() > 0.016 {
                params.vibrance =
                    (params.vibrance + (chroma_err * 280.0 * gain).clamp(-14.0, 20.0))
                        .clamp(-20.0, 24.0);
            }
        }
    }

    // Quantize cleanly while strictly guaranteeing the user's exact filter settings are preserved
    params.exposure = (params.exposure * 20.0).round() / 20.0;
    params.temperature = params.temperature.round();
    params.tint = params.tint.round();
    params.contrast = params.contrast.round();
    params.highlights = params.highlights.round();
    params.shadows = params.shadows.round();
    params.whites = params.whites.round();
    params.blacks = params.blacks.round();
    params.clarity = params.clarity.round();
    params.dehaze = params.dehaze.round();
    params.vibrance = params.vibrance.round();
    params.saturation = params.saturation.round();
    params.sharpen = params.sharpen.round();
    for ch in crate::ALL_HSL_CHANNELS {
        let b = params.hsl.band_mut(ch);
        b.hue = b.hue.round();
        b.saturation = b.saturation.round();
        b.luminance = b.luminance.round();
    }

    let clamped = params.clamped();
    let used_tools = collect_invoked_tools(&clamped);
    let diagnosis = build_scene_diagnosis_label(s);
    let film_name = crate::film_catalog::film_display_name(&clamped.film_id);
    let engine_tag = if s.used_neural_models {
        let dev = if s.engine_label.contains("NPU") {
            "NPU"
        } else if s.engine_label.contains("DirectML") || s.engine_label.contains("GPU") {
            "GPU"
        } else {
            "AI"
        };
        format!("{dev} {}ms", s.inference_ms)
    } else {
        "本地 AI".to_string()
    };
    let summary = format!("滤镜+自然精修 · {film_name} ({engine_tag})");

    FilmAdaptResult {
        params: clamped,
        diagnosis,
        used_tools,
        tune_tags: format!("{film_name} · 保留滤镜+自然精修"),
        summary,
        nima_score: None,
    }
}

/// Path 2 + NPU `NIMA` 8-candidate aesthetic closed-loop judge while strictly keeping the
/// user's exact active filter & optics intact!
pub fn build_ai_natural_retouch_preserving_film_with_nima<F>(
    frame: &DecodedFrame,
    current_params: &AdjustmentParams,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
    eval_nima_batch: F,
) -> FilmAdaptResult
where
    F: FnMut(&[f32]) -> Option<Vec<f32>>,
{
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let base = build_ai_natural_retouch_preserving_film(frame, current_params, Some(m), ctx);
    let proxy = downsample_frame_for_drag(frame, 224);
    refine_params_with_nima(&proxy, base, m, eval_nima_batch)
}

fn score_stock_for_scene(stock: &FilmStockMeta, s: &SemanticSceneStats) -> (f32, String) {
    let is_night = s.night_score > 0.46;
    let is_portrait = s.face_ratio > 0.022 || s.person_ratio > 0.14 || s.skin_ratio > 0.055;
    let is_landscape =
        (s.sky_ratio + s.foliage_ratio + s.water_ratio + s.nature_earth_ratio) > 0.24
            && !is_portrait;
    let is_street = s.architecture_ratio > 0.24 && !is_landscape;

    match stock.id {
        "cinestill-800t" => {
            let sc = 0.20
                + s.night_score * 1.15
                + s.light_source_ratio * 2.4
                + s.architecture_ratio * 0.25;
            let r = if is_night {
                "夜景灯光氛围 · 自动释放标志性红色红晕".into()
            } else {
                "冷青电影夜色基调".into()
            };
            (sc, r)
        }
        "kodak-2383" => {
            let sc = 0.50
                + s.night_score * 0.45
                + s.architecture_ratio * 0.35
                + s.person_ratio * 0.22;
            let r = if is_night {
                "夜景青橙电影印片 · 层次沉稳".into()
            } else {
                "电影感青橙叙事 · 暗部扎实高光通透".into()
            };
            (sc, r)
        }
        "kodak-portra-400" => {
            let sc = 0.38
                + s.person_ratio * 0.90
                + s.face_ratio * 3.0
                + s.skin_ratio * 1.6
                + s.backlit_ev.max(0.0) * 0.22;
            let r = if is_portrait {
                "检测到人物肤色 · 奶油通透人像首选".into()
            } else {
                "柔和宽容度暖调日常".into()
            };
            (sc, r)
        }
        "fuji-pro-400h" => {
            let sc = 0.34
                + s.person_ratio * 0.72
                + s.face_ratio * 2.2
                + s.skin_ratio * 1.4
                + s.sky_ratio * 0.45
                + s.water_ratio * 0.5
                - s.night_score * 0.45;
            let r = if is_portrait {
                "日系清透粉青肤色 · 空气感十足".into()
            } else {
                "清透空气感晴日胶片".into()
            };
            (sc, r)
        }
        "fuji-velvia-100" => {
            let sc = 0.20
                + s.foliage_ratio * 1.25
                + s.sky_ratio * 0.85
                + s.water_ratio * 0.9
                + s.nature_earth_ratio * 0.8
                - s.person_ratio * 0.65
                - s.night_score * 0.4;
            let r = if is_landscape {
                "检测到蓝天绿植风光 · 浓郁反转片张力".into()
            } else {
                "高饱和风景反转片".into()
            };
            (sc, r)
        }
        "kodak-ektar-100" => {
            let sc = 0.22
                + s.sky_ratio * 0.92
                + s.water_ratio * 0.80
                + s.nature_earth_ratio * 0.55
                + s.architecture_ratio * 0.35
                - s.person_ratio * 0.45
                - s.night_score * 0.4;
            (sc, "晴日明快蓝天与极细颗粒".into())
        }
        "fuji-classic-chrome" => {
            let sc = 0.44
                + s.architecture_ratio * 0.75
                + s.sky_ratio * 0.25
                + (1.0 - s.night_score) * 0.12;
            let r = if is_street {
                "街拍建筑纪实 · 沉稳青灰质感".into()
            } else {
                "经典纪实低饱和色调".into()
            };
            (sc, r)
        }
        "ricoh-gr-positive" => {
            let sc = 0.42 + s.architecture_ratio * 0.82 + s.night_score * 0.25;
            (sc, "理光扫街正片 · 光影立体饱和".into())
        }
        "leica-m9-ccd" => {
            let sc = 0.40
                + s.architecture_ratio * 0.58
                + s.sky_ratio * 0.32
                + s.person_ratio * 0.25
                + s.food_ratio * 0.50;
            (sc, "徕卡 CCD 德味深蓝与微反差".into())
        }
        "fuji-classic-neg" => {
            let sc = 0.40
                + s.indoor_score * 0.48
                + s.foliage_ratio * 0.38
                + s.food_ratio * 0.75
                + s.person_ratio * 0.24;
            (sc, "复古青绿暗部与暖调怀旧氛围".into())
        }
        "kodak-gold-200" => {
            let sc = 0.36
                + s.sky_ratio * 0.42
                + s.person_ratio * 0.35
                + s.food_ratio * 0.65
                - s.night_score * 0.35;
            (sc, "温暖金黄晴日胶片感".into())
        }
        "fuji-eterna-500t" => {
            let sc = 0.30
                + s.indoor_score * 0.55
                + s.night_score * 0.42
                + s.person_ratio * 0.30;
            (sc, "低反差电影柔调 · 细腻暗部过渡".into())
        }
        "pentax-harubeni" => {
            let sc = 0.22
                + s.foliage_ratio * 0.52
                + s.person_ratio * 0.40
                + s.sky_ratio * 0.32
                - s.night_score * 0.5;
            (sc, "轻盈春红樱粉与淡雅高光".into())
        }
        "ricoh-gr-hibw" | "kodak-trix-400" | "fuji-acros-100" | "leica-monochrom" => {
            let sc = 0.24 + s.architecture_ratio * 0.42 + s.night_score * 0.22;
            (sc, "经典黑白银盐光影张力".into())
        }
        _ => (0.30 + s.sky_ratio * 0.30, stock.tagline.into()),
    }
}

/// Aesthetic targets for the Closed-Loop Post-Film Master Solver, jointly calibrated by
/// film stock DNA × NPU-detected photographic theme.
struct MasterAestheticTarget {
    mid_luma: f32,
    face_l: f32,
    span_92_08: f32,
    black_p03: f32,
    highlight_p98: f32,
    chroma_p85: f32,
    clarity: f32,
    sharpen: f32,
    vignette: f32,
}

fn master_target_for(film_id: &str, s: &SemanticSceneStats) -> MasterAestheticTarget {
    let is_night = s.night_score > 0.46;
    let is_portrait = s.face_ratio > 0.020 || s.person_ratio > 0.14 || s.skin_ratio > 0.055;
    let fam = stock_style_family(film_id);

    let (mut mid, mut face_l, mut span, mut p03, mut chroma, mut clarity, mut sharpen, mut vig): (
        f32,
        f32,
        f32,
        f32,
        f32,
        f32,
        f32,
        f32,
    ) = match fam {
            MasterStyleFamily::AiryPastel => (0.51, 0.70, 0.61, 0.045, 0.105, -2.0, 9.0, -4.0),
            MasterStyleFamily::PortraitCreamy => (0.47, 0.67, 0.67, 0.036, 0.118, 0.0, 10.0, -6.0),
            MasterStyleFamily::CinemaMood => (0.40, 0.60, 0.74, 0.020, 0.132, 8.0, 13.0, -12.0),
            MasterStyleFamily::StreetDocumentary => {
                (0.42, 0.62, 0.73, 0.022, 0.120, 13.0, 17.0, -12.0)
            }
            MasterStyleFamily::VividLandscape => {
                (0.45, 0.63, 0.74, 0.024, 0.156, 12.0, 18.0, -6.0)
            }
            MasterStyleFamily::WarmNostalgia => (0.44, 0.64, 0.69, 0.028, 0.128, 5.0, 12.0, -8.0),
            MasterStyleFamily::Monochrome => (0.43, 0.63, 0.76, 0.018, 0.0, 15.0, 18.0, -14.0),
        };

    // Stock-specific refinements
    match film_id {
        "fuji-classic-chrome" => {
            chroma = 0.098;
            clarity = 10.0;
        }
        "fuji-eterna-500t" => {
            span = 0.62;
            p03 = 0.038;
            chroma = 0.100;
            clarity = 2.0;
        }
        "leica-m9-ccd" => {
            clarity = 14.0;
            sharpen = 18.0;
            vig = -14.0;
            chroma = 0.136;
        }
        "ricoh-gr-positive" => {
            clarity = 16.0;
            vig = -15.0;
            chroma = 0.145;
        }
        "cinestill-800t" => {
            mid = 0.34;
            p03 = 0.016;
            vig = -14.0;
        }
        _ => {}
    }

    // Scene-theme adaptations on top of stock DNA
    if is_night {
        mid = mid.min(0.29);
        face_l = (face_l - 0.10).clamp(0.46, 0.62);
        p03 = p03.min(0.015);
        clarity = clarity.clamp(0.0, 10.0);
        sharpen = sharpen.min(11.0); // never amplify high-ISO night noise
    } else if is_portrait {
        clarity = clarity.min(3.0);
        if matches!(fam, MasterStyleFamily::PortraitCreamy | MasterStyleFamily::AiryPastel) {
            clarity = -3.0;
        }
        sharpen = sharpen.min(12.0);
    } else if matches!(s.theme, MasterSceneTheme::Landscape) {
        clarity = clarity.max(10.0);
        sharpen = sharpen.max(15.0);
    }

    // Noise-aware sharpening guard
    sharpen *= (1.0 - s.source_noise_level * 0.55).clamp(0.35, 1.0);

    let highlight_p98 = if s.sky_ratio > 0.12 { 0.915 } else { 0.945 };

    MasterAestheticTarget {
        mid_luma: mid,
        face_l,
        span_92_08: span,
        black_p03: p03,
        highlight_p98,
        chroma_p85: chroma,
        clarity,
        sharpen,
        vignette: vig,
    }
}

struct PostFilmMetrics {
    p03: f32,
    p08: f32,
    p50: f32,
    p92: f32,
    p98: f32,
    highlight_clip_ratio: f32,
    shadow_crush_ratio: f32,
    chroma_p85: f32,
    chroma_p95: f32,
    has_face: bool,
    face_l: f32,
    face_a: f32,
    face_b: f32,
    face_chroma: f32,
    has_person: bool,
    person_l: f32,
    has_sky: bool,
    sky_p90: f32,
    sky_blue_ratio: f32,
    has_foliage: bool,
    foliage_chroma: f32,
}

/// Measures actual photometric, tonal, and semantic-region color metrics directly on the
/// **post-film rendered pixels** so the Master Solver closes the loop with zero guesswork!
fn measure_post_film_metrics(frame: &DecodedFrame, masks: &SemanticFilmMasks) -> PostFilmMetrics {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mw = masks.width as usize;
    let mh = masks.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let step = (w.max(h) / 96).max(1);
    let mut lumas = Vec::with_capacity((w / step + 1) * (h / step + 1));
    let mut chromas = Vec::with_capacity(lumas.capacity());
    let mut sky_lumas = Vec::with_capacity(1024);
    let mut sky_blue_cnt = 0u32;

    let mut hi_clip = 0u32;
    let mut lo_crush = 0u32;
    let mut total = 0u32;

    let mut face_l_sum = 0.0f64;
    let mut face_a_sum = 0.0f64;
    let mut face_b_sum = 0.0f64;
    let mut face_c_sum = 0.0f64;
    let mut face_w_sum = 0.0f64;

    let mut person_l_sum = 0.0f64;
    let mut person_w_sum = 0.0f64;

    let mut foliage_c_sum = 0.0f64;
    let mut foliage_w_sum = 0.0f64;

    let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
    let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;

    for y in (0..h).step_by(step) {
        let v = y as f32 * inv_h;
        for x in (0..w).step_by(step) {
            let u = x as f32 * inv_w;
            let off = (y * w + x) * 4;
            let r = src[off + 2] as f32 / 255.0;
            let g = src[off + 1] as f32 / 255.0;
            let b = src[off] as f32 / 255.0;
            let ys = luma_rec709(r, g, b);
            lumas.push(ys);
            total += 1;
            if ys > 0.975 {
                hi_clip += 1;
            }
            if ys < 0.020 {
                lo_crush += 1;
            }

            let lab = linear_srgb_to_oklab([
                srgb_u8_to_linear(src[off + 2]),
                srgb_u8_to_linear(src[off + 1]),
                srgb_u8_to_linear(src[off]),
            ]);
            let ch = lab[1].hypot(lab[2]);
            chromas.push(ch);

            if mw >= 2 && mh >= 2 {
                let fw = sample_mask_bilinear(&masks.face_mask, mw, mh, u, v);
                let sw = sample_mask_bilinear(&masks.skin_mask, mw, mh, u, v);
                let skin_w = fw.max(sw * 0.65);
                if skin_w > 0.25 {
                    let wt = skin_w as f64;
                    face_l_sum += lab[0] as f64 * wt;
                    face_a_sum += lab[1] as f64 * wt;
                    face_b_sum += lab[2] as f64 * wt;
                    face_c_sum += ch as f64 * wt;
                    face_w_sum += wt;
                }
                let pw = sample_mask_bilinear(&masks.person_mask, mw, mh, u, v);
                if pw > 0.25 {
                    let wt = pw as f64;
                    person_l_sum += lab[0] as f64 * wt;
                    person_w_sum += wt;
                }
                let kw = sample_mask_bilinear(&masks.sky_mask, mw, mh, u, v);
                if kw > 0.40 {
                    sky_lumas.push(ys);
                    let mx_c = r.max(g).max(b);
                    let mn_c = r.min(g).min(b);
                    if b > r + 0.03 && (mx_c - mn_c) > 0.055 {
                        sky_blue_cnt += 1;
                    }
                }
                let gw = sample_mask_bilinear(&masks.foliage_mask, mw, mh, u, v);
                if gw > 0.35 {
                    let wt = gw as f64;
                    foliage_c_sum += ch as f64 * wt;
                    foliage_w_sum += wt;
                }
            }
        }
    }

    lumas.sort_unstable_by(f32::total_cmp);
    chromas.sort_unstable_by(f32::total_cmp);
    sky_lumas.sort_unstable_by(f32::total_cmp);
    let pct = |arr: &[f32], q: f32| -> f32 {
        if arr.is_empty() {
            return 0.5;
        }
        arr[((arr.len() - 1) as f32 * q).round() as usize]
    };

    let inv_t = 1.0 / total.max(1) as f32;
    let has_face = face_w_sum >= 10.0;
    let has_person = person_w_sum >= 16.0;
    let has_sky = sky_lumas.len() >= 18;
    let has_foliage = foliage_w_sum >= 18.0;

    PostFilmMetrics {
        p03: pct(&lumas, 0.03),
        p08: pct(&lumas, 0.08),
        p50: pct(&lumas, 0.50),
        p92: pct(&lumas, 0.92),
        p98: pct(&lumas, 0.98),
        highlight_clip_ratio: hi_clip as f32 * inv_t,
        shadow_crush_ratio: lo_crush as f32 * inv_t,
        chroma_p85: pct(&chromas, 0.85),
        chroma_p95: pct(&chromas, 0.95),
        has_face,
        face_l: if has_face {
            (face_l_sum / face_w_sum) as f32
        } else {
            0.0
        },
        face_a: if has_face {
            (face_a_sum / face_w_sum) as f32
        } else {
            0.0
        },
        face_b: if has_face {
            (face_b_sum / face_w_sum) as f32
        } else {
            0.0
        },
        face_chroma: if has_face {
            (face_c_sum / face_w_sum) as f32
        } else {
            0.0
        },
        has_person,
        person_l: if has_person {
            (person_l_sum / person_w_sum) as f32
        } else {
            0.0
        },
        has_sky,
        sky_p90: if has_sky { pct(&sky_lumas, 0.90) } else { 0.0 },
        sky_blue_ratio: if has_sky {
            sky_blue_cnt as f32 / sky_lumas.len().max(1) as f32
        } else {
            0.0
        },
        has_foliage,
        foliage_chroma: if has_foliage {
            (foliage_c_sum / foliage_w_sum) as f32
        } else {
            0.0
        },
    }
}

/// Crafts a stock- and scene-tailored monotone Fritsch-Carlson Tone Curve (Luma + delicate R/B
/// analog split) so the AI Retouch Agent sculpts real highlight roll-off and shadow toe!
fn build_agent_tone_curve(film_id: &str, s: &SemanticSceneStats) -> ToneCurveParams {
    let mut curve = ToneCurveParams::default();
    let is_night = s.night_score > 0.46;
    let fam = stock_style_family(film_id);

    let luma_pts = match fam {
        MasterStyleFamily::AiryPastel => vec![
            CurvePoint::new(0.0, if is_night { 0.014 } else { 0.032 }),
            CurvePoint::new(0.26, 0.275),
            CurvePoint::new(0.55, 0.570),
            CurvePoint::new(0.84, 0.855),
            CurvePoint::new(1.0, 0.985),
        ],
        MasterStyleFamily::PortraitCreamy => vec![
            CurvePoint::new(0.0, if is_night { 0.012 } else { 0.020 }),
            CurvePoint::new(0.25, 0.255),
            CurvePoint::new(0.52, 0.532),
            CurvePoint::new(0.82, 0.836),
            CurvePoint::new(1.0, 0.986),
        ],
        MasterStyleFamily::CinemaMood => vec![
            CurvePoint::new(0.0, if is_night { 0.008 } else { 0.015 }),
            CurvePoint::new(0.24, 0.218),
            CurvePoint::new(0.50, 0.502),
            CurvePoint::new(0.76, 0.784),
            CurvePoint::new(1.0, 0.988),
        ],
        MasterStyleFamily::WarmNostalgia => vec![
            CurvePoint::new(0.0, 0.022),
            CurvePoint::new(0.24, 0.224),
            CurvePoint::new(0.52, 0.525),
            CurvePoint::new(0.78, 0.796),
            CurvePoint::new(1.0, 0.982),
        ],
        MasterStyleFamily::StreetDocumentary | MasterStyleFamily::VividLandscape => vec![
            CurvePoint::new(0.0, 0.004),
            CurvePoint::new(0.24, 0.222),
            CurvePoint::new(0.50, 0.504),
            CurvePoint::new(0.78, 0.802),
            CurvePoint::new(1.0, 0.996),
        ],
        MasterStyleFamily::Monochrome => vec![
            CurvePoint::new(0.0, 0.0),
            CurvePoint::new(0.24, 0.212),
            CurvePoint::new(0.50, 0.505),
            CurvePoint::new(0.76, 0.794),
            CurvePoint::new(1.0, 1.0),
        ],
    };
    *curve.channel_mut(CurveChannel::Luma) = luma_pts;

    // Subtle analog channel split in Blue/Red curves for color stocks (restrained so skin stays pure!)
    match fam {
        MasterStyleFamily::CinemaMood => {
            *curve.channel_mut(CurveChannel::Blue) = vec![
                CurvePoint::new(0.0, 0.020),
                CurvePoint::new(0.32, 0.325),
                CurvePoint::new(0.75, 0.742),
                CurvePoint::new(1.0, 0.988),
            ];
        }
        MasterStyleFamily::AiryPastel => {
            *curve.channel_mut(CurveChannel::Blue) = vec![
                CurvePoint::new(0.0, 0.024),
                CurvePoint::new(0.35, 0.358),
                CurvePoint::new(0.78, 0.784),
                CurvePoint::new(1.0, 0.992),
            ];
        }
        MasterStyleFamily::WarmNostalgia => {
            *curve.channel_mut(CurveChannel::Red) = vec![
                CurvePoint::new(0.0, 0.0),
                CurvePoint::new(0.52, 0.528),
                CurvePoint::new(0.80, 0.812),
                CurvePoint::new(1.0, 1.0),
            ];
        }
        _ => {}
    }

    curve.clamped()
}

/// Crafts delicate, harmonious OkLab Shadow/Highlight Split Toning per film family × lighting mood.
fn build_agent_split_toning(film_id: &str, s: &SemanticSceneStats) -> SplitToningParams {
    let is_mono = find_builtin_film(film_id).is_some_and(|m| m.is_monochrome);
    if is_mono {
        return SplitToningParams::default();
    }
    let fam = stock_style_family(film_id);
    let is_night = s.night_score > 0.46;
    match fam {
        MasterStyleFamily::CinemaMood => SplitToningParams {
            shadows_hue: if is_night { 202.0 } else { 210.0 },
            shadows_sat: if is_night { 14.0 } else { 11.0 },
            highlights_hue: 42.0,
            highlights_sat: 9.0,
            balance: -8.0,
        },
        MasterStyleFamily::PortraitCreamy => SplitToningParams {
            shadows_hue: 214.0,
            shadows_sat: 6.0,
            highlights_hue: 38.0,
            highlights_sat: 9.0,
            balance: 10.0,
        },
        MasterStyleFamily::AiryPastel => SplitToningParams {
            shadows_hue: 192.0,
            shadows_sat: 9.0,
            highlights_hue: 34.0,
            highlights_sat: 7.0,
            balance: 14.0,
        },
        MasterStyleFamily::WarmNostalgia => SplitToningParams {
            shadows_hue: 174.0,
            shadows_sat: 10.0,
            highlights_hue: 46.0,
            highlights_sat: 11.0,
            balance: 0.0,
        },
        MasterStyleFamily::StreetDocumentary => SplitToningParams {
            shadows_hue: 214.0,
            shadows_sat: 8.0,
            highlights_hue: 44.0,
            highlights_sat: 5.0,
            balance: -12.0,
        },
        MasterStyleFamily::VividLandscape => SplitToningParams {
            shadows_hue: 212.0,
            shadows_sat: 6.0,
            highlights_hue: 48.0,
            highlights_sat: 8.0,
            balance: 6.0,
        },
        MasterStyleFamily::Monochrome => SplitToningParams::default(),
    }
}

/// Collects the exact list of LumaView tools actively invoked by the AI Retouch Agent.
fn collect_invoked_tools(p: &AdjustmentParams) -> Vec<&'static str> {
    let mut tools = Vec::with_capacity(9);
    if !p.film_id.is_empty() && p.enabled_film {
        tools.push("胶片");
    }
    if p.local_tone_fusion > 0.02 {
        tools.push("逆光融合");
    }
    if p.temperature.abs() >= 1.0 || p.tint.abs() >= 1.0 {
        tools.push("白平衡");
    }
    if p.exposure.abs() >= 0.05
        || p.contrast.abs() >= 1.0
        || p.highlights.abs() >= 1.0
        || p.shadows.abs() >= 1.0
        || p.whites.abs() >= 1.0
        || p.blacks.abs() >= 1.0
    {
        tools.push("影调");
    }
    if !p.tone_curve.is_identity() {
        tools.push("曲线");
    }
    if !p.hsl.is_identity() {
        tools.push("HSL");
    }
    if !p.split_toning.is_identity() {
        tools.push("分色");
    }
    if p.clarity.abs() >= 1.0
        || p.dehaze.abs() >= 1.0
        || p.sharpen >= 1.0
        || p.vignette.abs() >= 1.0
    {
        tools.push("细节");
    }
    if p.film_halation >= 1.0 || p.film_bloom >= 1.0 || p.film_grain >= 1.0 {
        tools.push("光学");
    }
    if p.enabled_ai_spatial && p.depth_relight.abs() >= 1.0 {
        tools.push("3D立体光");
    }
    if p.enabled_ai_spatial && p.depth_blur >= 1.0 {
        tools.push("光学虚化");
    }
    if p.enabled_ai_spatial && p.neural_relight >= 1.0 {
        tools.push("暗光重构");
    }
    if p.enabled_ai_spatial && p.ai_denoise >= 1.0 {
        tools.push("AI降噪");
    }
    tools
}

fn build_scene_diagnosis_label(s: &SemanticSceneStats) -> String {
    let mut parts: Vec<&'static str> = Vec::with_capacity(3);
    parts.push(s.theme.label_zh());
    if s.backlit_ev > 0.90 && s.theme != MasterSceneTheme::BacklitPortrait {
        parts.push("大光比");
    } else if s.sky_ratio > 0.16 && s.foliage_ratio > 0.12 {
        parts.push("蓝天绿植");
    } else if s.light_source_ratio > 0.02 && s.night_score > 0.42 {
        parts.push("灯光氛围");
    }
    if s.source_noise_level > 0.45 {
        parts.push("高感降噪护质");
    }
    parts.join(" · ")
}

/// Core 2-pass Closed-Loop Full-Tool AI Retouch Agent:
/// 1. Initializes the chosen film stock + semantic optics + tone curve + OkLab split toning + HDR fusion
/// 2. Applies the ACTUAL full tool stack + NPU/GPU semantic masks onto a 192px proxy first
/// 3. Measures real post-grade face/subject/sky/foliage/highlight/shadow/chroma metrics
/// 4. Iteratively solves white-box exposure, contrast, highlights, shadows, whites, blacks, WB,
///    8-ch HSL, vibrance, saturation, clarity, dehaze, sharpen & vignette!
fn solve_master_film_closed_loop(
    proxy: &DecodedFrame,
    film_id: &str,
    masks: &SemanticFilmMasks,
    ctx: &AutoContext,
) -> FilmAdaptResult {
    let s = &masks.stats;
    let meta = find_builtin_film(film_id);
    let is_mono = meta.is_some_and(|m| m.is_monochrome);
    let is_night = s.night_score > 0.46;
    let target = master_target_for(film_id, s);

    // Always start from clean defaults so switching between Master Filters NEVER leaks stale edits!
    let mut params = AdjustmentParams {
        film_id: film_id.to_string(),
        enabled_film: true,
        film_strength: meta.map(|m| m.default_strength).unwrap_or(0.90),
        film_ai_adapt: if s.used_neural_models { 0.84 } else { 0.68 },
        film_grain_size: meta.map(|m| m.default_grain_size).unwrap_or(1.0),
        ..Default::default()
    };

    // 1. Optical film parameters calibrated to scene noise, skin presence & lighting
    let default_skin = meta.map(|m| m.default_skin_protect).unwrap_or(0.55);
    if is_mono {
        params.film_skin_protect = 0.0;
    } else if s.face_ratio > 0.015 || s.skin_ratio > 0.035 || s.person_ratio > 0.12 {
        params.film_skin_protect = (default_skin + 0.20).clamp(0.50, 0.90);
    } else {
        params.film_skin_protect = (default_skin * 0.50).clamp(0.0, 0.50);
    }

    let base_grain = meta.map(|m| m.default_grain).unwrap_or(16.0);
    let noise_atten = (1.0 - s.source_noise_level * 0.62).clamp(0.30, 1.0);
    params.film_grain = (base_grain * noise_atten).round();

    let base_hal = meta.map(|m| m.default_halation).unwrap_or(14.0);
    let hal_mult = if is_night || s.light_source_ratio > 0.015 {
        1.28
    } else if s.sky_ratio > 0.24 {
        0.50
    } else {
        0.95
    };
    params.film_halation = (base_hal * hal_mult).clamp(0.0, 92.0).round();
    params.film_bloom = meta.map(|m| m.default_bloom).unwrap_or(10.0);

    // 2. Sculpt Tone Curve, OkLab Split Toning, Backlit HDR, 3D Depth Relight & Retinexformer
    //    BEFORE closed-loop passes so passes 0 & 1 observe the EXACT combined visual outcome!
    params.tone_curve = build_agent_tone_curve(film_id, s);
    params.split_toning = build_agent_split_toning(film_id, s);
    if !is_night && s.backlit_ev > 0.95 {
        params.local_tone_fusion = (((s.backlit_ev - 0.85) * 0.26).clamp(0.16, 0.36) * 20.0).round() / 20.0;
    }
    // Pillar 1 & 3: Automatic 3D Depth Relighting when Depth Anything V2 found clear 3D separation
    if let Some(df) = masks.depth_field.as_deref()
        && df.depth_contrast > 0.18
    {
        let base_relight = match s.theme {
            MasterSceneTheme::BacklitPortrait => 22.0,
            MasterSceneTheme::Portrait | MasterSceneTheme::FoodStillLife => 16.0,
            MasterSceneTheme::Landscape | MasterSceneTheme::StreetArchitecture => 11.0,
            MasterSceneTheme::NightNeon => 10.0,
            MasterSceneTheme::IndoorCafe | MasterSceneTheme::Everyday => 12.0,
        };
        params.depth_relight = (base_relight * (df.depth_contrast / 0.35).clamp(0.6, 1.25))
            .clamp(6.0, 26.0)
            .round();
    }
    // Pillar 2: Automatic Retinexformer guided illumination when dark/backlit photo needs lift
    if let Some(rf) = masks.retinex_gain.as_deref()
        && rf.mean_gain > 1.06
    {
        let need = ((rf.mean_gain - 1.0) * 85.0).clamp(14.0, 42.0);
        params.neural_relight = if is_night {
            (need * 0.65).clamp(10.0, 28.0).round()
        } else {
            need.round()
        };
    }

    // 3. Gentle initial pre-seed from neutral classical analysis + NPU FiveK retoucher cues
    let sweet_ev = meta.map(|m| m.sweet_spot_ev).unwrap_or(0.0);
    let sweet_temp = meta.map(|m| m.sweet_spot_temp).unwrap_or(0.0);
    if let Ok(auto_rep) = auto_adjust(proxy, ctx) {
        let mut init_ev = auto_rep.params.exposure * 0.46 + sweet_ev * 0.62 + s.fivek_ev_delta * 0.35;
        if is_night {
            init_ev = init_ev.clamp(-0.35, 0.25);
        }
        params.exposure = init_ev.clamp(-1.10, 1.10);
        if !is_mono {
            params.temperature = (auto_rep.params.temperature * 0.46
                + sweet_temp * 0.70
                + s.fivek_warmth_delta * 0.28)
                .clamp(-36.0, 36.0);
            params.tint = (auto_rep.params.tint * 0.45).clamp(-20.0, 20.0);
        }
        params.highlights = (auto_rep.params.highlights * 0.55).clamp(-55.0, 20.0);
        params.shadows = (auto_rep.params.shadows * 0.50).clamp(-20.0, 48.0);
        params.dehaze = (auto_rep.params.dehaze * 0.55).clamp(0.0, 24.0);
        params.contrast = (s.fivek_contrast_delta * 0.35).clamp(-10.0, 14.0);
    }

    // Apply theme-calibrated detail & optical framing baseline
    params.clarity = target.clarity;
    params.sharpen = target.sharpen;
    params.vignette = target.vignette;

    // 4. TWO-PASS CLOSED-LOOP POST-FILM SOLVER:
    //    Apply the ACTUAL film LUT + curve + split toning + NPU/GPU masks first, inspect real
    //    rendered pixels, then refine light, color, 8-ch HSL & vibrance!
    let mut did_backlit_rescue = params.local_tone_fusion > 0.05;
    let mut did_skin_polish = false;
    let mut did_sky_depth = false;
    let mut did_black_polish = false;
    let mut did_contrast_tune = false;

    for pass in 0..2 {
        let gain = if pass == 0 { 0.74 } else { 0.44 };
        let rendered = apply_adjustments_with_context(
            proxy,
            &params,
            RenderQuality::Preview,
            Some(masks),
            None,
        )
        .unwrap_or_else(|_| proxy.clone());
        let m = measure_post_film_metrics(&rendered, masks);

        // 4a. Subject-first exposure & backlit shadow recovery measured AFTER the film LUT
        let global_luma_err = target.mid_luma - m.p50;
        let subject_err = if m.has_face {
            (target.face_l - m.face_l) * 0.70 + global_luma_err * 0.30
        } else if m.has_person {
            (target.face_l - 0.04 - m.person_l) * 0.55 + global_luma_err * 0.45
        } else {
            global_luma_err
        };

        let mut d_ev = (subject_err * 2.1 * gain).clamp(-0.65, 0.70);
        if is_night {
            d_ev = d_ev.clamp(-0.30, 0.22);
        }
        if d_ev > 0.08 && (m.p98 > target.highlight_p98 || m.highlight_clip_ratio > 0.012) {
            let shadow_shift = (d_ev * 58.0).clamp(0.0, 34.0);
            params.shadows = (params.shadows + shadow_shift).clamp(-30.0, 68.0);
            params.highlights = (params.highlights - shadow_shift * 0.55).clamp(-72.0, 20.0);
            d_ev *= 0.38;
            did_backlit_rescue = true;
        }
        params.exposure = (params.exposure + d_ev).clamp(-1.35, 1.35);

        if s.backlit_ev > 0.80 && (m.has_face || m.has_person) {
            let subj_l = if m.has_face { m.face_l } else { m.person_l };
            if subj_l < target.face_l - 0.04 {
                let lift = ((target.face_l - subj_l) * 125.0 * gain).clamp(0.0, 30.0);
                params.shadows = (params.shadows + lift).clamp(-25.0, 68.0);
                params.highlights = (params.highlights - lift * 0.75).clamp(-74.0, 15.0);
                did_backlit_rescue = true;
            }
        }

        // 4b. Highlight & true sky highlight recovery vs dull-white sparkle lift
        let sky_over = if m.has_sky {
            (m.sky_p90 - 0.89).max(0.0)
        } else {
            0.0
        };
        let hi_over = (m.p98 - target.highlight_p98).max(0.0) + sky_over * 0.9;
        if hi_over > 0.010 || m.highlight_clip_ratio > 0.014 {
            let pull = (hi_over * 260.0 * gain + m.highlight_clip_ratio * 220.0 * gain)
                .clamp(4.0, 38.0);
            params.highlights = (params.highlights - pull).clamp(-76.0, 24.0);
            params.whites = (params.whites - pull * 0.35).clamp(-35.0, 30.0);
        } else if !is_night && m.p92 < 0.74 {
            let boost = ((0.78 - m.p92) * 105.0 * gain).clamp(0.0, 24.0);
            params.whites = (params.whites + boost).clamp(-28.0, 32.0);
        }

        // 4c. Shadow floor & black-point polish (anti-crush + anti-hazy-gray!)
        let black_err = target.black_p03 - m.p03;
        if !is_night && (black_err > 0.010 || m.shadow_crush_ratio > 0.055) {
            let lift = (black_err * 320.0 * gain
                + (m.shadow_crush_ratio - 0.04).max(0.0) * 140.0 * gain)
                .clamp(0.0, 24.0);
            params.blacks = (params.blacks + lift * 0.65).clamp(-32.0, 30.0);
            params.shadows = (params.shadows + lift * 0.75).clamp(-28.0, 68.0);
            did_black_polish = true;
        } else if black_err < -0.022 && m.p08 > 0.12 {
            let deepen = ((-black_err) * 260.0 * gain).clamp(4.0, 24.0);
            params.blacks = (params.blacks - deepen).clamp(-34.0, 24.0);
            if !is_night && m.p08 > 0.16 {
                params.dehaze = (params.dehaze + deepen * 0.45).clamp(0.0, 28.0);
            }
            did_black_polish = true;
        }

        // 4d. Dynamic tonal span breathing (contrast)
        let actual_span = (m.p92 - m.p08).max(0.05);
        let span_err = target.span_92_08 - actual_span;
        if span_err.abs() > 0.035 {
            let dc = (span_err * 95.0 * gain).clamp(-16.0, 22.0);
            params.contrast = (params.contrast + dc).clamp(-24.0, 32.0);
            if dc.abs() >= 5.0 {
                did_contrast_tune = true;
            }
        }

        // 4e. Full 8-Channel Semantic HSL + WB + Vibrance/Saturation Calibration AFTER Film LUT
        if is_mono {
            if pass == 0 {
                if s.sky_ratio > 0.12 {
                    params.hsl.blue.luminance = -22.0;
                    params.hsl.aqua.luminance = -12.0;
                    did_sky_depth = true;
                }
                if m.has_face {
                    params.hsl.orange.luminance = 12.0;
                    params.hsl.red.luminance = 6.0;
                    did_skin_polish = true;
                }
            }
        } else {
            // Face/skin post-film hue & chroma refinement
            if m.has_face {
                let face_hue = m.face_b.atan2(m.face_a);
                if m.face_a < 0.022 || face_hue > 1.12 {
                    params.tint = (params.tint + 4.5 * gain).clamp(-22.0, 22.0);
                    params.hsl.orange.hue = (params.hsl.orange.hue - 6.0 * gain).clamp(-14.0, 14.0);
                    params.hsl.orange.luminance =
                        (params.hsl.orange.luminance + 7.5 * gain).clamp(-10.0, 18.0);
                    did_skin_polish = true;
                } else if m.face_a > 0.095 || m.face_chroma > 0.128 {
                    params.hsl.orange.saturation =
                        (params.hsl.orange.saturation - 14.0 * gain).clamp(-24.0, 12.0);
                    params.hsl.red.saturation =
                        (params.hsl.red.saturation - 10.0 * gain).clamp(-22.0, 12.0);
                    params.hsl.orange.hue = (params.hsl.orange.hue + 6.0 * gain).clamp(-14.0, 14.0);
                    params.hsl.orange.luminance =
                        (params.hsl.orange.luminance + 5.5 * gain).clamp(-10.0, 18.0);
                    did_skin_polish = true;
                } else if m.face_l < target.face_l - 0.03 {
                    params.hsl.orange.luminance =
                        (params.hsl.orange.luminance + 6.5 * gain).clamp(-8.0, 16.0);
                    did_skin_polish = true;
                }
            }

            // True blue sky & coastal water selective HSL refinement
            if m.has_sky && !is_night && m.sky_p90 > 0.72 && m.sky_blue_ratio > 0.22 {
                let sky_push = ((m.sky_p90 - 0.70) * 48.0 * gain).clamp(3.0, 14.0);
                params.hsl.blue.luminance =
                    (params.hsl.blue.luminance - sky_push).clamp(-22.0, 8.0);
                params.hsl.blue.saturation =
                    (params.hsl.blue.saturation + sky_push * 0.65).clamp(-10.0, 18.0);
                params.hsl.aqua.luminance =
                    (params.hsl.aqua.luminance - sky_push * 0.45).clamp(-14.0, 8.0);
                did_sky_depth = true;
            }
            if pass == 0 && s.water_ratio > 0.08 && !is_night {
                params.hsl.aqua.saturation = (params.hsl.aqua.saturation + 8.0).clamp(-12.0, 18.0);
                params.hsl.aqua.luminance = (params.hsl.aqua.luminance - 5.0).clamp(-16.0, 10.0);
            }

            // Organic foliage editorial toning (green + yellow separation)
            if m.has_foliage {
                if m.foliage_chroma > 0.145 {
                    let tame = ((m.foliage_chroma - 0.145) * 140.0 * gain).clamp(3.0, 14.0);
                    params.hsl.green.saturation =
                        (params.hsl.green.saturation - tame).clamp(-22.0, 14.0);
                    params.hsl.green.luminance =
                        (params.hsl.green.luminance - tame * 0.45).clamp(-16.0, 10.0);
                } else if pass == 0
                    && matches!(
                        stock_style_family(film_id),
                        MasterStyleFamily::CinemaMood | MasterStyleFamily::WarmNostalgia
                    )
                {
                    params.hsl.green.hue = (params.hsl.green.hue + 8.0).clamp(-18.0, 18.0);
                    params.hsl.yellow.hue = (params.hsl.yellow.hue - 6.0).clamp(-16.0, 16.0);
                }
            }

            // Night neon & practical light palette separation (aqua/purple/magenta)
            if pass == 0 && is_night && s.light_source_ratio > 0.012 {
                params.hsl.aqua.saturation = (params.hsl.aqua.saturation + 10.0).clamp(-15.0, 22.0);
                params.hsl.purple.saturation =
                    (params.hsl.purple.saturation + 8.0).clamp(-15.0, 18.0);
                params.hsl.magenta.saturation =
                    (params.hsl.magenta.saturation + 8.0).clamp(-15.0, 18.0);
            }

            // Food / warm still-life appetizing palette enrichment
            if pass == 0 && s.food_ratio > 0.04 {
                params.hsl.red.saturation = (params.hsl.red.saturation + 8.0).clamp(-15.0, 20.0);
                params.hsl.yellow.saturation =
                    (params.hsl.yellow.saturation + 6.0).clamp(-15.0, 18.0);
            }

            // Global post-film chroma balance via skin-safe Vibrance & guard Saturation
            let chroma_err = target.chroma_p85 - m.chroma_p85;
            if chroma_err.abs() > 0.014 {
                let dv = (chroma_err * 320.0 * gain).clamp(-16.0, 22.0);
                params.vibrance = (params.vibrance + dv).clamp(-22.0, 28.0);
            }
            if m.chroma_p95 > 0.235 {
                let over = ((m.chroma_p95 - 0.235) * 180.0 * gain).clamp(2.0, 14.0);
                params.saturation = (params.saturation - over).clamp(-18.0, 10.0);
            }
        }
    }

    // 5. Clean human-readable quantization so Pro Tab white-box values look intentional and crisp
    params.exposure = (params.exposure * 20.0).round() / 20.0;
    params.temperature = params.temperature.round();
    params.tint = params.tint.round();
    params.contrast = params.contrast.round();
    params.highlights = params.highlights.round();
    params.shadows = params.shadows.round();
    params.whites = params.whites.round();
    params.blacks = params.blacks.round();
    params.clarity = params.clarity.round();
    params.dehaze = params.dehaze.round();
    params.vibrance = params.vibrance.round();
    params.saturation = params.saturation.round();
    params.sharpen = params.sharpen.round();
    params.vignette = params.vignette.round();
    for ch in crate::ALL_HSL_CHANNELS {
        let b = params.hsl.band_mut(ch);
        b.hue = b.hue.round();
        b.saturation = b.saturation.round();
        b.luminance = b.luminance.round();
    }

    let clamped = params.clamped();
    let used_tools = collect_invoked_tools(&clamped);
    let diagnosis = build_scene_diagnosis_label(s);

    // 6. Compose concise user-facing tune tags showing what the AI Agent refined
    let mut tags: Vec<&'static str> = Vec::with_capacity(4);
    if clamped.depth_relight >= 8.0 {
        tags.push("3D立体打光");
    }
    if clamped.neural_relight >= 10.0 && tags.len() < 3 {
        tags.push("暗光重构");
    }
    if did_backlit_rescue && tags.len() < 3 {
        tags.push("逆光融合");
    } else if clamped.exposure.abs() >= 0.15 && tags.len() < 3 {
        tags.push(if clamped.exposure > 0.0 {
            "曝光提亮"
        } else {
            "高光压暗"
        });
    }
    if did_skin_polish {
        tags.push(if is_mono { "人像提亮" } else { "肤色精修" });
    }
    if did_sky_depth {
        tags.push(if is_mono { "滤镜压空" } else { "蓝天深化" });
    }
    if !clamped.tone_curve.is_identity() && tags.len() < 3 {
        tags.push("曲线塑形");
    }
    if !clamped.split_toning.is_identity() && tags.len() < 3 {
        tags.push("分离色调");
    }
    if is_night && clamped.film_halation >= 28.0 && tags.len() < 3 {
        tags.push("夜景红晕");
    } else if did_black_polish && tags.len() < 3 {
        tags.push(if clamped.blacks < 0.0 {
            "通透压黑"
        } else {
            "暗部通透"
        });
    } else if did_contrast_tune && tags.len() < 3 {
        tags.push("影调精修");
    }
    if tags.is_empty() {
        tags.push("全套精修");
    }
    tags.truncate(3);
    let tune_tags = tags.join(" · ");

    let engine_tag = if s.used_neural_models {
        let dev = if s.engine_label.contains("NPU") {
            "NPU"
        } else if s.engine_label.contains("DirectML") || s.engine_label.contains("GPU") {
            "GPU"
        } else {
            "AI"
        };
        format!("{dev} {}ms", s.inference_ms)
    } else {
        "AI 精算".to_string()
    };
    let name = crate::film_catalog::film_display_name(film_id);
    let short_tags = tags.iter().take(2).copied().collect::<Vec<_>>().join("/");
    let summary = format!("AI 大师 · {name} · {short_tags} ({engine_tag})");

    FilmAdaptResult {
        params: clamped,
        diagnosis,
        used_tools,
        tune_tags,
        summary,
        nima_score: None,
    }
}

/// Film-free **「AI 全自动精修（不套滤镜）」**: runs the same NPU/GPU semantic perception +
/// FiveK neural deltas + Adaptive 3D LUT foundation + closed-loop light/WB/curve/HSL/detail tuning
/// for natural, clean, filterless studio finishing.
pub fn build_ai_natural_retouch_params(
    frame: &DecodedFrame,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
) -> FilmAdaptResult {
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let s = &m.stats;
    let proxy = downsample_frame_for_drag(frame, 192);
    let (mut params, profile_name) = run_local_adaptive_lut(&proxy, ctx)
        .map(|(rep, name)| (rep.params, name))
        .unwrap_or_else(|_| (AdjustmentParams::default(), "自然平衡"));

    // Clear film layer strictly
    params.film_id.clear();
    params.film_grain = 0.0;
    params.film_halation = 0.0;
    params.film_bloom = 0.0;

    // Incorporate NPU FiveK retoucher cues, 3D depth sculpt & Retinexformer guided recovery
    params.exposure = ((params.exposure + s.fivek_ev_delta * 0.35).clamp(-1.25, 1.25) * 20.0).round() / 20.0;
    params.temperature = (params.temperature + s.fivek_warmth_delta * 0.30).clamp(-35.0, 35.0).round();
    params.contrast = (params.contrast + s.fivek_contrast_delta * 0.35).clamp(-18.0, 26.0).round();
    params.vibrance = (params.vibrance + s.fivek_chroma_delta * 0.35).clamp(-18.0, 26.0).round();

    if let Some(df) = m.depth_field.as_deref()
        && df.depth_contrast > 0.18
    {
        params.depth_relight = (14.0 * (df.depth_contrast / 0.35).clamp(0.6, 1.2)).clamp(6.0, 20.0).round();
    }
    if let Some(rf) = m.retinex_gain.as_deref()
        && rf.mean_gain > 1.06
    {
        params.neural_relight = ((rf.mean_gain - 1.0) * 75.0).clamp(12.0, 36.0).round();
    }

    if s.night_score <= 0.46 && s.backlit_ev > 0.90 {
        params.local_tone_fusion = (((s.backlit_ev - 0.85) * 0.25).clamp(0.15, 0.35) * 20.0).round() / 20.0;
        params.shadows = (params.shadows + 14.0).clamp(-20.0, 62.0).round();
        params.highlights = (params.highlights - 16.0).clamp(-68.0, 15.0).round();
    }
    if s.face_ratio > 0.018 || s.skin_ratio > 0.04 {
        params.clarity = params.clarity.min(3.0);
        params.sharpen = params.sharpen.clamp(6.0, 12.0);
        params.hsl.orange.luminance = 6.0;
    } else {
        params.clarity = params.clarity.clamp(8.0, 18.0);
        params.sharpen = (params.sharpen.max(12.0) * (1.0 - s.source_noise_level * 0.5)).round();
    }

    // Gentle natural S-curve (no color cast)
    *params.tone_curve.channel_mut(CurveChannel::Luma) = vec![
        CurvePoint::new(0.0, 0.004),
        CurvePoint::new(0.25, 0.238),
        CurvePoint::new(0.50, 0.504),
        CurvePoint::new(0.76, 0.774),
        CurvePoint::new(1.0, 0.996),
    ];

    // Closed-loop verification pass for natural highlights & true blue sky
    let rendered =
        apply_adjustments_with_context(&proxy, &params, RenderQuality::Preview, Some(m), None)
            .unwrap_or_else(|_| proxy.clone());
    let pm = measure_post_film_metrics(&rendered, m);
    if pm.has_sky && s.night_score <= 0.46 && pm.sky_p90 > 0.74 && pm.sky_blue_ratio > 0.22 {
        params.hsl.blue.luminance = -10.0;
        params.hsl.blue.saturation = 8.0;
    }
    if pm.p98 > 0.955 {
        params.highlights = (params.highlights - 14.0).clamp(-72.0, 15.0).round();
    }

    let clamped = params.clamped();
    let used_tools = collect_invoked_tools(&clamped);
    let diagnosis = build_scene_diagnosis_label(s);
    let tune_tags = format!("{profile_name} · 自然无滤镜精修");
    let engine_tag = if s.used_neural_models {
        let dev = if s.engine_label.contains("NPU") {
            "NPU"
        } else if s.engine_label.contains("DirectML") || s.engine_label.contains("GPU") {
            "GPU"
        } else {
            "AI"
        };
        format!("{dev} {}ms", s.inference_ms)
    } else {
        "本地 AI".to_string()
    };
    let summary = format!("AI 自然精修 · {profile_name} ({engine_tag})");

    FilmAdaptResult {
        params: clamped,
        diagnosis,
        used_tools,
        tune_tags,
        summary,
        nima_score: None,
    }
}

/// Applies **「AI 大师滤镜」** closed-loop post-film calibration for any `film_id`
/// (built-in 20 stocks OR user-imported `.cube`/HaldCLUT):
/// 1. Applies the film stock + NPU semantic masks onto a fast 192px proxy first
/// 2. Iteratively measures actual post-film face/sky/shadow/highlight/chroma errors
/// 3. Outputs full white-box basic + tone + WB + 8-ch HSL + clarity/dehaze/sharpen/vignette + optics!
pub fn build_ai_adapted_film_params(
    frame: &DecodedFrame,
    film_id: &str,
    _base: &AdjustmentParams,
    masks: Option<&SemanticFilmMasks>,
    ctx: &AutoContext,
) -> FilmAdaptResult {
    let owned;
    let m = match masks {
        Some(existing) => existing,
        None => {
            owned = build_fallback_heuristic_masks(frame);
            &owned
        }
    };
    let proxy = downsample_frame_for_drag(frame, 192);
    solve_master_film_closed_loop(&proxy, film_id, m, ctx)
}

#[inline]
fn sample_mask_bilinear(mask: &[f32], mw: usize, mh: usize, u: f32, v: f32) -> f32 {
    let x = (u * (mw - 1) as f32).clamp(0.0, (mw - 1) as f32);
    let y = (v * (mh - 1) as f32).clamp(0.0, (mh - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(mw - 1);
    let y1 = (y0 + 1).min(mh - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let p00 = mask[y0 * mw + x0];
    let p10 = mask[y0 * mw + x1];
    let p01 = mask[y1 * mw + x0];
    let p11 = mask[y1 * mw + x1];
    let top = p00 + (p10 - p00) * tx;
    let bot = p01 + (p11 - p01) * tx;
    top + (bot - top) * ty
}

/// Applies pixel-accurate semantic pre-film conditioning in linear light BEFORE the film 3D LUT:
/// - FiveK neural pre-normalization LUT blend (if NPU FiveK model ran!)
/// - Backlit real-person gentle lift + real-sky highlight rolloff
/// - True sky & foliage stock-aware enhancement (Velvia / Classic Chrome / Ricoh GR Positive!)
pub fn apply_semantic_pre_film_linear(
    linear: &mut [[f32; 3]],
    width: u32,
    height: u32,
    params: &AdjustmentParams,
    masks: &SemanticFilmMasks,
) {
    let adapt = params.film_ai_adapt.clamp(0.0, 1.0);
    if !params.enabled_film || params.film_id.trim().is_empty() || adapt < 1e-3 {
        return;
    }

    let w = width as usize;
    let h = height as usize;
    let mw = masks.width as usize;
    let mh = masks.height as usize;
    if mw < 2 || mh < 2 || linear.len() != w * h {
        return;
    }
    let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
    let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;

    let is_mono = find_builtin_film(&params.film_id).is_some_and(|m| m.is_monochrome);
    let is_sky_stock = !is_mono
        && matches!(
            params.film_id.as_str(),
            "fuji-velvia-100"
                | "fuji-classic-chrome"
                | "kodak-ektar-100"
                | "ricoh-gr-positive"
                | "leica-m9-ccd"
        );
    let is_foliage_stock = !is_mono
        && matches!(
            params.film_id.as_str(),
            "fuji-velvia-100" | "fuji-classic-neg" | "fuji-pro-400h"
        );
    let backlit_lift = if masks.stats.backlit_ev > 0.75 && masks.stats.person_ratio > 0.05 {
        ((masks.stats.backlit_ev - 0.75) * 0.16 * adapt).clamp(0.0, 0.32)
    } else {
        0.0
    };
    let sky_pull = if masks.stats.sky_ratio > 0.06 {
        (0.10 * adapt * if is_sky_stock { 1.35 } else { 0.85 }).clamp(0.0, 0.18)
    } else {
        0.0
    };
    let fivek_lut = masks.fivek_pre_lut.as_deref();
    let fivek_blend = (0.36 * adapt).clamp(0.0, 0.45);

    linear
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, row)| {
            let v = y as f32 * inv_h;
            for (x, px) in row.iter_mut().enumerate() {
                let u = x as f32 * inv_w;

                // 1. Optional FiveK neural pre-normalization LUT
                if let Some(lut) = fivek_lut {
                    let srgb = [
                        linear_to_srgb_f32(px[0]),
                        linear_to_srgb_f32(px[1]),
                        linear_to_srgb_f32(px[2]),
                    ];
                    let norm_s = lut.sample_srgb(srgb);
                    let norm_l = [
                        srgb_to_linear_f32(norm_s[0]),
                        srgb_to_linear_f32(norm_s[1]),
                        srgb_to_linear_f32(norm_s[2]),
                    ];
                    let inv = 1.0 - fivek_blend;
                    px[0] = px[0] * inv + norm_l[0] * fivek_blend;
                    px[1] = px[1] * inv + norm_l[1] * fivek_blend;
                    px[2] = px[2] * inv + norm_l[2] * fivek_blend;
                }

                // 2. Semantic person backlit lift (upgraded to crisp 512px MODNet matte when present!)
                let pw = if backlit_lift > 1e-4 {
                    if let Some(sm) = masks.subject_matte.as_deref() {
                        sm.sample(u, v)
                    } else {
                        sample_mask_bilinear(&masks.person_mask, mw, mh, u, v)
                    }
                } else {
                    0.0
                };
                let kw = if sky_pull > 1e-4 || is_sky_stock {
                    sample_mask_bilinear(&masks.sky_mask, mw, mh, u, v)
                } else {
                    0.0
                };
                let fw = if is_foliage_stock {
                    sample_mask_bilinear(&masks.foliage_mask, mw, mh, u, v)
                } else {
                    0.0
                };

                if pw > 0.02 || kw > 0.02 || fw > 0.02 {
                    let gain = (1.0 + pw * backlit_lift - kw * sky_pull).clamp(0.76, 1.42);
                    px[0] *= gain;
                    px[1] *= gain;
                    px[2] *= gain;

                    if (is_sky_stock && kw > 0.05) || (is_foliage_stock && fw > 0.05) {
                        let mut lab = linear_srgb_to_oklab(*px);
                        if is_sky_stock && kw > 0.05 {
                            let s = 1.0 + 0.14 * kw * adapt;
                            lab[1] *= s;
                            lab[2] *= s;
                        }
                        if is_foliage_stock && fw > 0.05 {
                            let s = 1.0 + 0.12 * fw * adapt;
                            lab[1] *= s;
                            lab[2] *= s;
                        }
                        *px = oklab_to_linear_srgb(lab);
                    }
                }
            }
        });
}

/// Applies pixel-accurate true human face/skin protection AFTER the film 3D LUT using
/// MediaPipe Selfie Multiclass / SegFormer masks (so wooden furniture and sunset clouds receive
/// 100% of the film grade while real human faces stay luminous and naturally colored!).
pub fn apply_semantic_skin_protection_bgra(
    graded_bgra: &mut [u8],
    pre_film_bgra: &[u8],
    width: u32,
    height: u32,
    skin_protect: f32,
    masks: &SemanticFilmMasks,
) {
    let protect = skin_protect.clamp(0.0, 1.0);
    if protect < 1e-3 || !masks.stats.used_neural_models {
        return;
    }
    let w = width as usize;
    let h = height as usize;
    let mw = masks.width as usize;
    let mh = masks.height as usize;
    if mw < 2 || mh < 2 || graded_bgra.len() != w * h * 4 || pre_film_bgra.len() != w * h * 4 {
        return;
    }
    let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
    let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;

    graded_bgra
        .par_chunks_mut(w * 4)
        .zip(pre_film_bgra.par_chunks(w * 4))
        .enumerate()
        .for_each(|(y, (g_row, p_row))| {
            let v = y as f32 * inv_h;
            for (x, (gp, pp)) in g_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(p_row.as_chunks::<4>().0.iter())
                .enumerate()
            {
                let sw = sample_mask_bilinear(&masks.skin_mask, mw, mh, x as f32 * inv_w, v);
                if sw < 0.02 {
                    continue;
                }
                // Blend up to 58% toward pre-film hue/chroma on verified human faces, keeping film tonal mood
                let alpha = (sw * protect * 0.58).clamp(0.0, 0.62);
                let inv = 1.0 - alpha;
                gp[0] = (gp[0] as f32 * inv + pp[0] as f32 * alpha + 0.5).clamp(0.0, 255.0) as u8;
                gp[1] = (gp[1] as f32 * inv + pp[1] as f32 * alpha + 0.5).clamp(0.0, 255.0) as u8;
                gp[2] = (gp[2] as f32 * inv + pp[2] as f32 * alpha + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
}
