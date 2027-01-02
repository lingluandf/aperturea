//! LumaView pure-Rust professional scene-referred color adjustment & dual-track smart grading engine:
//! - Scene-referred linear `f32` pipeline (zero intermediate 8-bit clipping between stages)
//! - Bradford Chromatic Adaptation WB + Gray-Point Eyedropper + AgX/Sigmoid Filmic Highlight Rolloff
//! - Fritsch-Carlson Monotone Cubic Tone Curves (Luma + R/G/B) & 8-Channel Selective HSL (baked into 33³ LUT)
//! - OkLab Shadow/Highlight Split Toning, `log2(Y)` Dual-Scale Guided Filter + `SourceSpatialCache`,
//!   RawTherapee-style linear `satBlend` Dehaze, Noise-Gated Sharpen & Radial Vignette
//! - Route 2: Ultra-Light Local Image-Adaptive 3D LUT Engine (<12ms offline)
//! - Route 3: OpenAI-Compatible Cloud Vision LLM hand-holding prompt, telemetry grounding & CandidateVerifier

pub mod adaptive_lut;
pub mod ai_prompt;
pub mod ai_protocol;
pub mod auto;
pub mod color;
pub mod curve;
mod dehaze;
pub mod denoise_fx;
pub mod depth_fx;
pub mod film_ai;
pub mod film_catalog;
mod fusion;
pub mod grain;
mod guided;
pub mod halation;
pub mod hsl;
pub mod lut;
pub mod lut_io;
pub mod neural_fx;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lumaview_codec::DecodedFrame;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use adaptive_lut::{ADAPTIVE_BASIS_NAMES, NUM_ADAPTIVE_BASES, run_local_adaptive_lut};
pub use auto::{auto_adjust, estimate_auto_wb, estimate_haze_score};
pub use color::{SplitToningParams, pick_white_balance_from_srgb, slider_to_approx_kelvin};
pub use curve::{CurveChannel, CurvePoint, ToneCurveParams, sample_monotone_curve_lut};
pub use denoise_fx::{
    DRUNET_MODEL_VERSION, DRUNET_OVERLAP, DRUNET_STRIDE, DRUNET_TILE_SIZE, DenoiseDiagnostics,
    compute_drunet_tile_grid, diagnose_frame_noise, run_drunet_tiled_frame,
    strength_to_drunet_sigma,
};
pub use depth_fx::{
    BOKEH_MASK_VERSION, DepthField, SubjectMatte, apply_depth_lens_blur_bgra,
    apply_depth_lens_blur_bgra_with_options, apply_depth_relight_linear, preprocess_depth_518_nchw,
    preprocess_modnet_512_nchw,
};
pub use film_ai::{
    FilmAdaptResult, FilmRecommendation, FiveKBasisLuts, MasterFilmPreset, MasterSceneTheme,
    SemanticFilmMasks, SemanticSceneStats, build_ai_adapted_film_params, build_ai_master_presets,
    build_ai_master_presets_with_nima, build_ai_natural_retouch_params,
    build_ai_natural_retouch_params_with_nima, build_ai_natural_retouch_preserving_film,
    build_ai_natural_retouch_preserving_film_with_nima, build_fallback_heuristic_masks,
    build_masks_from_neural_outputs, preprocess_fivek_256_nchw, preprocess_segformer_512_nchw,
    preprocess_selfie_256_nhwc, recommend_film_stocks, refine_params_with_nima,
};
pub use film_catalog::{
    BUILTIN_FILM_STOCKS, FilmBrand, FilmStockMeta, film_display_name, find_builtin_film,
};
pub use hsl::{ALL_HSL_CHANNELS, HslBand, HslChannel, HslParams};
pub use lut::ColorLut3D;
pub use lut_io::{CustomLutEntry, RgbCubeLut, scan_custom_luts_in_dir};
pub use neural_fx::{
    NIMA_BATCH_SIZE, NIMA_SIDE, RETINEX_SIDE, RetinexGainField, build_nima_candidates,
    decode_nima_scores, estimate_linear_noise_hint, preprocess_retinexformer_512_nchw,
    render_nima_batch_tensor, select_best_nima_candidate, should_auto_run_retinex,
};

pub const PARAMS_VERSION: u16 = 2;

const EPS: f32 = 1e-4;

#[inline]
fn clean_clamp(v: f32, min: f32, max: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    let c = v.clamp(min, max);
    if c.abs() < EPS { 0.0 } else { c }
}

#[inline]
fn quantize_milli(v: f32) -> i32 {
    let q = (v * 1000.0).round() as i32;
    if q == 0 { 0 } else { q }
}

fn default_true() -> bool {
    true
}

fn default_one() -> f32 {
    1.0
}

fn default_neg_one() -> f32 {
    -1.0
}

fn default_film_ai_adapt() -> f32 {
    0.75
}

fn default_film_skin_protect() -> f32 {
    0.55
}

fn default_adaptive_weights() -> [f32; NUM_ADAPTIVE_BASES] {
    [1.0, 0.0, 0.0, 0.0, 0.0]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdjustmentParams {
    pub version: u16,
    /// Cool (-100) to warm (+100) Bradford chromatic adaptation temperature shift.
    pub temperature: f32,
    /// Green (-100) to magenta (+100) Duv tint shift.
    pub tint: f32,
    /// Exposure compensation in stops (-4.0 ..= +4.0 EV).
    pub exposure: f32,
    /// Perceptual contrast around 18% middle gray (-100 ..= +100).
    pub contrast: f32,
    /// Linear log2(Y) edge-preserving highlight recovery/boost (-100 ..= +100).
    pub highlights: f32,
    /// Linear log2(Y) edge-preserving shadow lift/deepening (-100 ..= +100).
    pub shadows: f32,
    /// Smooth white-point shoulder adjustment (-100 ..= +100).
    pub whites: f32,
    /// Smooth black-point toe adjustment (-100 ..= +100).
    pub blacks: f32,
    /// Midtone edge-preserving micro-contrast (-100 ..= +100).
    pub clarity: f32,
    /// Linear-light hybrid DCP + CAP + satBlend dehaze (-100 ..= +100).
    pub dehaze: f32,
    /// Intelligent low-saturation boost with skin-tone protection (-100 ..= +100).
    pub vibrance: f32,
    /// Luminance-preserving saturation (-100 ..= +100).
    pub saturation: f32,
    /// Single-image pseudo-multi-exposure Mertens fusion weight (0.0 ..= 1.0).
    pub local_tone_fusion: f32,
    /// Edge-aware noise-gated sharpening (0.0 ..= 100.0).
    pub sharpen: f32,
    /// Smooth radial vignette (-100.0 darken edges ..= +100.0 lighten edges).
    pub vignette: f32,
    /// Monotone cubic Hermite tone curves (Luma + R / G / B).
    pub tone_curve: ToneCurveParams,
    /// 8-channel selective HSL mixer.
    pub hsl: HslParams,
    /// Perceptual OkLab shadows/highlights split toning.
    pub split_toning: SplitToningParams,
    /// Route-2 Local Image-Adaptive 3D LUT fusion blend strength (0.0 ..= 1.0).
    pub adaptive_lut_strength: f32,
    /// Basis weights for the 5-basis Local Image-Adaptive 3D LUT.
    #[serde(default = "default_adaptive_weights")]
    pub adaptive_lut_weights: [f32; NUM_ADAPTIVE_BASES],
    /// Per-section non-destructive enable switches (eye toggles).
    #[serde(default = "default_true")]
    pub enabled_basic: bool,
    #[serde(default = "default_true")]
    pub enabled_curve: bool,
    #[serde(default = "default_true")]
    pub enabled_hsl: bool,
    #[serde(default = "default_true")]
    pub enabled_detail_grade: bool,
    /// Multi-brand camera & film emulation stock ID (empty = off, e.g. `"kodak-2383"` or `"custom:<path>"`).
    #[serde(default)]
    pub film_id: String,
    /// Film LUT / profile blend intensity (`0.0..=1.0`).
    #[serde(default = "default_one")]
    pub film_strength: f32,
    /// AI scene-adaptive film pre-conditioning & semantic enhancement strength (`0.0..=1.0`).
    #[serde(default = "default_film_ai_adapt")]
    pub film_ai_adapt: f32,
    /// Semantic / color-space human skin-tone protection (`0.0..=1.0`).
    #[serde(default = "default_film_skin_protect")]
    pub film_skin_protect: f32,
    /// 3-octave luminance-dependent organic silver-halide film grain (`0.0..=100.0`).
    #[serde(default)]
    pub film_grain: f32,
    /// Film grain particle size multiplier (`0.5..=2.0`).
    #[serde(default = "default_one")]
    pub film_grain_size: f32,
    /// Linear-light multi-scale optical red-orange Halation (`0.0..=100.0`).
    #[serde(default)]
    pub film_halation: f32,
    /// Subtle warm optical highlight Bloom / Pro-Mist (`0.0..=100.0`).
    #[serde(default)]
    pub film_bloom: f32,
    /// Non-destructive Film Simulation master toggle (eye switch).
    #[serde(default = "default_true")]
    pub enabled_film: bool,
    /// Non-destructive AI Spatial & Neural Restoration section toggle (eye switch).
    #[serde(default = "default_true")]
    pub enabled_ai_spatial: bool,
    /// Pillar 1 & 3: 3D Depth Relighting (`-50.0..=50.0`: positive = subject key light + bg depth).
    #[serde(default)]
    pub depth_relight: f32,
    /// Pillar 1 & 3: Optical 3D Depth-of-Field Lens Blur (`0.0..=100.0`).
    #[serde(default)]
    pub depth_blur: f32,
    /// Optical focus plane (`< 0.0` = auto subject focus, `0.0..=1.0` = far-to-near depth plane).
    #[serde(default = "default_neg_one")]
    pub depth_focus: f32,
    /// Optical bokeh edge safety mode (`true` = Natural Edge [default], `false` = Strong Bokeh;
    /// foreground halo exclusion stays active in both modes).
    #[serde(default = "default_true")]
    pub depth_natural_edge: bool,
    /// Pillar 2: `Retinexformer` guided neural dark-light / backlit illumination (`0.0..=100.0`).
    #[serde(default)]
    pub neural_relight: f32,
    /// Pillar 4: `DRUNet Color` tiled NPU/GPU continuous-sigma AI denoise (`0.0..=100.0`).
    #[serde(default)]
    pub ai_denoise: f32,
}

impl Default for AdjustmentParams {
    fn default() -> Self {
        Self {
            version: PARAMS_VERSION,
            temperature: 0.0,
            tint: 0.0,
            exposure: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
            local_tone_fusion: 0.0,
            sharpen: 0.0,
            vignette: 0.0,
            tone_curve: ToneCurveParams::default(),
            hsl: HslParams::default(),
            split_toning: SplitToningParams::default(),
            adaptive_lut_strength: 0.0,
            adaptive_lut_weights: default_adaptive_weights(),
            enabled_basic: true,
            enabled_curve: true,
            enabled_hsl: true,
            enabled_detail_grade: true,
            film_id: String::new(),
            film_strength: 1.0,
            film_ai_adapt: 0.75,
            film_skin_protect: 0.55,
            film_grain: 0.0,
            film_grain_size: 1.0,
            film_halation: 0.0,
            film_bloom: 0.0,
            enabled_film: true,
            enabled_ai_spatial: true,
            depth_relight: 0.0,
            depth_blur: 0.0,
            depth_focus: -1.0,
            depth_natural_edge: true,
            neural_relight: 0.0,
            ai_denoise: 0.0,
        }
    }
}

impl AdjustmentParams {
    pub fn clamped(&self) -> Self {
        let mut weights = [0.0f32; NUM_ADAPTIVE_BASES];
        let mut sum = 0.0f32;
        for (i, &w) in self.adaptive_lut_weights.iter().enumerate() {
            let cw = if w.is_finite() { w.clamp(0.0, 1.0) } else { 0.0 };
            weights[i] = cw;
            sum += cw;
        }
        if sum < 1e-4 {
            weights = default_adaptive_weights();
        } else {
            for w in &mut weights {
                *w /= sum;
            }
        }

        Self {
            version: if self.version == 0 {
                PARAMS_VERSION
            } else {
                self.version
            },
            temperature: clean_clamp(self.temperature, -100.0, 100.0),
            tint: clean_clamp(self.tint, -100.0, 100.0),
            exposure: clean_clamp(self.exposure, -4.0, 4.0),
            contrast: clean_clamp(self.contrast, -100.0, 100.0),
            highlights: clean_clamp(self.highlights, -100.0, 100.0),
            shadows: clean_clamp(self.shadows, -100.0, 100.0),
            whites: clean_clamp(self.whites, -100.0, 100.0),
            blacks: clean_clamp(self.blacks, -100.0, 100.0),
            clarity: clean_clamp(self.clarity, -100.0, 100.0),
            dehaze: clean_clamp(self.dehaze, -100.0, 100.0),
            vibrance: clean_clamp(self.vibrance, -100.0, 100.0),
            saturation: clean_clamp(self.saturation, -100.0, 100.0),
            local_tone_fusion: clean_clamp(self.local_tone_fusion, 0.0, 1.0),
            sharpen: clean_clamp(self.sharpen, 0.0, 100.0),
            vignette: clean_clamp(self.vignette, -100.0, 100.0),
            tone_curve: self.tone_curve.clamped(),
            hsl: self.hsl.clamped(),
            split_toning: self.split_toning.clamped(),
            adaptive_lut_strength: clean_clamp(self.adaptive_lut_strength, 0.0, 1.0),
            adaptive_lut_weights: weights,
            enabled_basic: self.enabled_basic,
            enabled_curve: self.enabled_curve,
            enabled_hsl: self.enabled_hsl,
            enabled_detail_grade: self.enabled_detail_grade,
            film_id: self.film_id.trim().to_string(),
            film_strength: clean_clamp(self.film_strength, 0.0, 1.0),
            film_ai_adapt: clean_clamp(self.film_ai_adapt, 0.0, 1.0),
            film_skin_protect: clean_clamp(self.film_skin_protect, 0.0, 1.0),
            film_grain: clean_clamp(self.film_grain, 0.0, 100.0),
            film_grain_size: if self.film_grain_size.is_finite() {
                self.film_grain_size.clamp(0.5, 2.0)
            } else {
                1.0
            },
            film_halation: clean_clamp(self.film_halation, 0.0, 100.0),
            film_bloom: clean_clamp(self.film_bloom, 0.0, 100.0),
            enabled_film: self.enabled_film,
            enabled_ai_spatial: self.enabled_ai_spatial,
            depth_relight: clean_clamp(self.depth_relight, -50.0, 50.0),
            depth_blur: clean_clamp(self.depth_blur, 0.0, 100.0),
            depth_focus: if !self.depth_focus.is_finite() || self.depth_focus < 0.0 {
                -1.0
            } else {
                self.depth_focus.clamp(0.0, 1.0)
            },
            depth_natural_edge: self.depth_natural_edge,
            neural_relight: clean_clamp(self.neural_relight, 0.0, 100.0),
            ai_denoise: clean_clamp(self.ai_denoise, 0.0, 100.0),
        }
    }

    pub fn has_active_film_lut(&self) -> bool {
        self.enabled_film && !self.film_id.trim().is_empty() && self.film_strength > EPS
    }

    pub fn has_film_optics(&self) -> bool {
        self.enabled_film
            && (self.film_grain > EPS || self.film_halation > EPS || self.film_bloom > EPS)
    }

    pub fn has_ai_spatial_ops(&self) -> bool {
        let p = self.clamped();
        p.enabled_ai_spatial
            && (p.depth_relight != 0.0 || p.depth_blur > EPS || p.neural_relight > EPS)
    }

    pub fn has_ai_denoise(&self) -> bool {
        let p = self.clamped();
        p.enabled_ai_spatial && p.ai_denoise > EPS
    }

    pub fn has_global_ops(&self) -> bool {
        let p = self.clamped();
        let basic_global = p.enabled_basic
            && (p.temperature != 0.0
                || p.tint != 0.0
                || p.exposure != 0.0
                || p.contrast != 0.0
                || p.whites != 0.0
                || p.blacks != 0.0
                || p.vibrance != 0.0
                || p.saturation != 0.0);
        let curve_on = p.enabled_curve && !p.tone_curve.is_identity();
        let hsl_on = p.enabled_hsl && !p.hsl.is_identity();
        let split_on = p.enabled_detail_grade && !p.split_toning.is_identity();
        let adaptive_on = p.adaptive_lut_strength > 0.0;
        let film_on = p.has_active_film_lut();
        basic_global || curve_on || hsl_on || split_on || adaptive_on || film_on
    }

    pub fn has_local_ops(&self) -> bool {
        let p = self.clamped();
        let basic_local = p.enabled_basic && (p.highlights != 0.0 || p.shadows != 0.0);
        let detail_local = p.enabled_detail_grade
            && (p.clarity != 0.0
                || p.dehaze != 0.0
                || p.sharpen != 0.0
                || p.vignette != 0.0
                || p.local_tone_fusion != 0.0);
        let film_local = p.has_film_optics();
        let spatial_local = p.has_ai_spatial_ops();
        basic_local || detail_local || film_local || spatial_local
    }

    pub fn is_identity(&self) -> bool {
        !self.has_global_ops() && !self.has_local_ops() && !self.has_ai_denoise()
    }

    pub fn fingerprint(&self) -> AdjustmentFingerprint {
        let p = self.clamped();
        if p.is_identity() {
            return AdjustmentFingerprint::IDENTITY;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"lumaview-adjust-v2");
        hasher.update(&p.version.to_le_bytes());
        hasher.update(&[
            u8::from(p.enabled_basic),
            u8::from(p.enabled_curve),
            u8::from(p.enabled_hsl),
            u8::from(p.enabled_detail_grade),
            u8::from(p.enabled_film),
            u8::from(p.enabled_ai_spatial),
        ]);
        if p.has_ai_spatial_ops() || p.has_ai_denoise() {
            hasher.update(b"ai_spatial:");
            hasher.update(&[u8::from(p.depth_natural_edge)]);
            for sv in [
                p.depth_relight,
                p.depth_blur,
                p.depth_focus,
                p.neural_relight,
                p.ai_denoise,
            ] {
                hasher.update(&quantize_milli(sv).to_le_bytes());
            }
        }
        if p.has_active_film_lut() || p.has_film_optics() {
            hasher.update(b"film:");
            hasher.update(p.film_id.as_bytes());
            for fv in [
                p.film_strength,
                p.film_ai_adapt,
                p.film_skin_protect,
                p.film_grain,
                p.film_grain_size,
                p.film_halation,
                p.film_bloom,
            ] {
                hasher.update(&quantize_milli(fv).to_le_bytes());
            }
        }
        for v in [
            p.temperature,
            p.tint,
            p.exposure,
            p.contrast,
            p.highlights,
            p.shadows,
            p.whites,
            p.blacks,
            p.clarity,
            p.dehaze,
            p.vibrance,
            p.saturation,
            p.local_tone_fusion,
            p.sharpen,
            p.vignette,
            p.split_toning.shadows_hue,
            p.split_toning.shadows_sat,
            p.split_toning.highlights_hue,
            p.split_toning.highlights_sat,
            p.split_toning.balance,
            p.adaptive_lut_strength,
        ] {
            hasher.update(&quantize_milli(v).to_le_bytes());
        }
        for w in p.adaptive_lut_weights {
            hasher.update(&quantize_milli(w).to_le_bytes());
        }
        for band in p.hsl.bands() {
            hasher.update(&quantize_milli(band.hue).to_le_bytes());
            hasher.update(&quantize_milli(band.saturation).to_le_bytes());
            hasher.update(&quantize_milli(band.luminance).to_le_bytes());
        }
        for pts in [
            &p.tone_curve.luma,
            &p.tone_curve.red,
            &p.tone_curve.green,
            &p.tone_curve.blue,
        ] {
            hasher.update(&(pts.len() as u32).to_le_bytes());
            for pt in pts {
                hasher.update(&quantize_milli(pt.x).to_le_bytes());
                hasher.update(&quantize_milli(pt.y).to_le_bytes());
            }
        }
        AdjustmentFingerprint(*hasher.finalize().as_bytes())
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AdjustmentFingerprint(pub [u8; 32]);

impl AdjustmentFingerprint {
    pub const IDENTITY: Self = Self([0u8; 32]);

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for b in self.0 {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }
}

impl Default for AdjustmentFingerprint {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenderQuality {
    Preview,
    Full,
}

#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Debug, Error)]
pub enum AdjustError {
    #[error("无效的图像帧: {0}")]
    InvalidFrame(&'static str),
    #[error("调色任务已取消")]
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct AutoContext {
    pub is_raw_source: bool,
    pub preserve_mood: bool,
    pub enable_local_fusion: bool,
    pub center_weighted: bool,
}

impl Default for AutoContext {
    fn default() -> Self {
        Self {
            is_raw_source: false,
            preserve_mood: true,
            enable_local_fusion: true,
            center_weighted: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneClass {
    LowKey,
    Normal,
    HighKey,
    BacklitHighDr,
    HazyLowContrast,
}

#[derive(Clone, Debug)]
pub struct WbEstimate {
    pub temperature: f32,
    pub tint: f32,
    pub confidence: f32,
    pub illuminant_rgb: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct AutoReport {
    pub params: AdjustmentParams,
    pub wb_confidence: f32,
    pub estimated_illuminant_rgb: [f32; 3],
    pub scene_class: SceneClass,
    pub haze_score: f32,
    pub dynamic_range_stops: f32,
}

fn validate_frame(frame: &DecodedFrame) -> Result<(), AdjustError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(AdjustError::InvalidFrame("图像尺寸不能为 0"));
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(AdjustError::InvalidFrame("图像尺寸溢出"))?;
    if frame.bgra_pixels.len() != expected {
        return Err(AdjustError::InvalidFrame("BGRA 像素缓冲区长度与尺寸不匹配"));
    }
    Ok(())
}

/// Fast content-based source cache key (samples 64 pixels + ptr + dims, < 1 microsecond).
fn frame_source_cache_id(frame: &DecodedFrame) -> u64 {
    let bytes = frame.bgra_pixels.as_slice();
    let len = bytes.len();
    let mut h: u64 = (bytes.as_ptr() as usize as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ ((frame.width as u64) << 32)
        ^ (frame.height as u64);
    let step = (len / 64).max(4);
    let mut i = 0usize;
    while i + 3 < len {
        let word = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as u64;
        h = h.rotate_left(11).wrapping_add(word);
        i += step;
    }
    if h == 0 { 1 } else { h }
}

/// Downsamples a `DecodedFrame` cleanly to `max_edge` for ultra-fast interactive slider/curve
/// scrubbing (e.g., 1280px drag proxy -> ~1.5ms LUT / ~6ms local ops!).
pub fn downsample_frame_for_drag(frame: &DecodedFrame, max_edge: u32) -> DecodedFrame {
    let max_dim = frame.width.max(frame.height);
    if max_edge == 0 || max_dim <= max_edge {
        return frame.clone();
    }
    let scale = max_edge as f32 / max_dim as f32;
    let tw = ((frame.width as f32 * scale).round() as u32).max(1);
    let th = ((frame.height as f32 * scale).round() as u32).max(1);
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let mut dst = vec![0u8; (tw as usize) * (th as usize) * 4];

    let sx_scale = if tw > 1 { (sw - 1) as f32 / (tw - 1) as f32 } else { 0.0 };
    let sy_scale = if th > 1 { (sh - 1) as f32 / (th - 1) as f32 } else { 0.0 };
    let x_map: Vec<(usize, usize, f32)> = (0..tw as usize)
        .map(|x| {
            let fx = (x as f32 * sx_scale).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            (x0, x1, fx - x0 as f32)
        })
        .collect();

    dst.par_chunks_mut((tw as usize) * 4)
        .enumerate()
        .for_each(|(y, out_row)| {
            let fy = (y as f32 * sy_scale).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let ty = fy - y0 as f32;
            let r0 = &src[y0 * sw * 4..(y0 + 1) * sw * 4];
            let r1 = &src[y1 * sw * 4..(y1 + 1) * sw * 4];
            for (x, px) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x0, x1, tx) = x_map[x];
                let i0 = x0 * 4;
                let i1 = x1 * 4;
                for c in 0..4 {
                    let top = r0[i0 + c] as f32 + (r0[i1 + c] as f32 - r0[i0 + c] as f32) * tx;
                    let bot = r1[i0 + c] as f32 + (r1[i1 + c] as f32 - r1[i0 + c] as f32) * tx;
                    px[c] = (top + (bot - top) * ty + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        });

    DecodedFrame {
        width: tw,
        height: th,
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        bgra_pixels: Arc::new(dst),
        source: frame.source,
        color_space: frame.color_space.clone(),
    }
}

/// Main scene-referred color adjustment pipeline. Input and output are BGRA8 `DecodedFrame`s;
/// alpha channel and frame metadata are strictly preserved.
///
/// - Short-circuits in O(1) (`Arc` clone) when `params.is_identity()` is true.
/// - Pure global / curve / HSL / split-toning / adaptive-LUT path uses a single 33³ tetrahedral
///   3D LUT in `Preview` (~4–6ms on 2560px, ~1.5ms on 1280px drag proxy!).
/// - Local ops (`dehaze`, `highlights`, `shadows`, `clarity`, `sharpen`, `vignette`) run in a
///   single scene-referred linear `f32` buffer (zero intermediate 8-bit clipping!) backed by
///   `SourceSpatialCache`, converting to display BGRA8 once at the very end.
pub fn apply_adjustments(
    frame: &DecodedFrame,
    params: &AdjustmentParams,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<DecodedFrame, AdjustError> {
    apply_adjustments_with_context(frame, params, quality, None, cancel)
}

/// Fast (<0.5ms per card) film-only thumbnail preview renderer for the Custom Film Gallery grid.
pub fn render_film_thumbnail_preview(thumb: &DecodedFrame, film_id: &str) -> DecodedFrame {
    let p = AdjustmentParams {
        film_id: film_id.to_string(),
        enabled_film: true,
        film_strength: film_catalog::find_builtin_film(film_id)
            .map(|m| m.default_strength)
            .unwrap_or(0.92),
        film_skin_protect: 0.0,
        film_ai_adapt: 0.0,
        ..Default::default()
    };
    apply_adjustments_with_context(thumb, &p, RenderQuality::Preview, None, None)
        .unwrap_or_else(|_| thumb.clone())
}

/// Fast (<1.5ms per card) full **「AI 大师滤镜」** thumbnail preview renderer showing the
/// ACTUAL solved basic + HSL + film + semantic mask look right on the Master Filter card.
pub fn render_master_thumbnail_preview(
    thumb: &DecodedFrame,
    params: &AdjustmentParams,
    semantic_masks: Option<&SemanticFilmMasks>,
) -> DecodedFrame {
    apply_adjustments_with_context(thumb, params, RenderQuality::Preview, semantic_masks, None)
        .unwrap_or_else(|_| thumb.clone())
}

/// Full scene-referred pipeline with optional `SemanticFilmMasks` (from local Intel NPU ONNX
/// neural models or pure-Rust fallback) for pixel-accurate skin protection, sky/foliage film
/// conditioning, FiveK pre-normalization, and daytime-sky Halation gating.
pub fn apply_adjustments_with_context(
    frame: &DecodedFrame,
    params: &AdjustmentParams,
    quality: RenderQuality,
    semantic_masks: Option<&SemanticFilmMasks>,
    cancel: Option<&CancelToken>,
) -> Result<DecodedFrame, AdjustError> {
    validate_frame(frame)?;
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let p = params.clamped();
    if !p.has_global_ops() && !p.has_local_ops() {
        // Pure identity OR pure `ai_denoise` (which was already applied to `frame` pre-grading)
        return Ok(frame.clone());
    }

    let active_semantic_film = semantic_masks.is_some() && p.has_active_film_lut();
    let neural_skin_active = semantic_masks.is_some_and(|m| m.stats.used_neural_models)
        && p.has_active_film_lut()
        && p.film_skin_protect > EPS
        && !film_catalog::find_builtin_film(&p.film_id).is_some_and(|m| m.is_monochrome);

    // Fast path: pure global + curve + HSL + split toning + adaptive/film 3D LUT (zero linear buffer alloc!)
    if !p.has_local_ops() && !active_semantic_film {
        let mut pixels = vec![0u8; frame.bgra_pixels.len()];
        match quality {
            RenderQuality::Preview => {
                let lut = ColorLut3D::build_global(&p);
                lut.apply_bgra_parallel(&frame.bgra_pixels, &mut pixels, cancel)?;
            }
            RenderQuality::Full => {
                lut::apply_global_full_parallel(&frame.bgra_pixels, &mut pixels, &p, cancel)?;
            }
        }
        return Ok(DecodedFrame {
            width: frame.width,
            height: frame.height,
            orig_width: frame.orig_width,
            orig_height: frame.orig_height,
            bgra_pixels: Arc::new(pixels),
            source: frame.source,
            color_space: frame.color_space.clone(),
        });
    }

    // Scene-referred linear f32 pipeline (zero intermediate 8-bit truncation!)
    let source_id = frame_source_cache_id(frame);
    let n = (frame.width as usize) * (frame.height as usize);
    let mut linear = vec![[0.0f32; 3]; n];
    linear
        .par_chunks_mut(16_384)
        .zip(frame.bgra_pixels.par_chunks(16_384 * 4))
        .try_for_each(|(l_chunk, s_chunk)| {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(AdjustError::Cancelled);
            }
            for (slot, sp) in l_chunk.iter_mut().zip(s_chunk.as_chunks::<4>().0.iter()) {
                *slot = [
                    color::srgb_u8_to_linear(sp[2]),
                    color::srgb_u8_to_linear(sp[1]),
                    color::srgb_u8_to_linear(sp[0]),
                ];
            }
            Ok(())
        })?;

    // Stage 0.5 (linear): Retinexformer Guided Neural Illumination Reconstruction (100% sharp!)
    if p.enabled_ai_spatial
        && p.neural_relight > EPS
        && let Some(field) = semantic_masks.and_then(|m| m.retinex_gain.as_deref())
    {
        neural_fx::apply_retinex_gain_linear(
            &mut linear,
            frame.width,
            frame.height,
            p.neural_relight,
            field,
        );
    }

    // Stage 1 (linear): Hybrid DCP + CAP + Sky-Protected + satBlend Dehaze
    if p.enabled_detail_grade && p.dehaze != 0.0 {
        dehaze::apply_dehaze_linear(
            &mut linear,
            source_id,
            frame.width,
            frame.height,
            p.dehaze,
            quality,
            cancel,
        )?;
    }

    // Stage 2 (linear): log2(Y) Highlights/Shadows + Clarity + Noise-Gated Sharpen + Vignette
    guided::apply_local_ops_linear(
        &mut linear,
        source_id,
        frame.width,
        frame.height,
        &p,
        quality,
        cancel,
    )?;

    // Stage 2.4 (linear): 3D Depth Relighting (Depth Anything V2 + MODNet hair-level matte)
    if p.enabled_ai_spatial
        && p.depth_relight.abs() > EPS
        && let Some(masks) = semantic_masks
    {
        depth_fx::apply_depth_relight_linear(
            &mut linear,
            frame.width,
            frame.height,
            p.depth_relight,
            p.depth_focus,
            masks.depth_field.as_deref(),
            masks.subject_matte.as_deref(),
            cancel,
        )?;
    }

    // Stage 2.5 (linear): Semantic AI Pre-Film Conditioning (FiveK pre-norm + backlit person + sky/foliage)
    if let Some(masks) = semantic_masks
        && p.has_active_film_lut()
        && p.film_ai_adapt > EPS
    {
        film_ai::apply_semantic_pre_film_linear(&mut linear, frame.width, frame.height, &p, masks);
    }

    // Stage 2.6 (linear): Optical Multi-Scale Red-Orange Halation + Highlight Bloom
    if p.enabled_film && (p.film_halation > EPS || p.film_bloom > EPS) {
        let hal_profile = film_catalog::halation_profile_for_film(&p.film_id);
        let gate = semantic_masks.map(|m| (m.halation_gate.as_slice(), m.width, m.height));
        halation::apply_halation_and_bloom_linear(
            &mut linear,
            frame.width,
            frame.height,
            p.film_halation,
            p.film_bloom,
            hal_profile,
            gate,
            quality,
            cancel,
        )?;
    }

    // Stage 3 (linear -> display BGRA8): WB + Exposure + Adaptive LUT + OkLab Split + Filmic Rolloff
    // + Contrast + Tone Curves + 8-Ch HSL + Vibrance/Saturation + Camera/Film Simulation LUT
    let mut pixels = vec![0u8; frame.bgra_pixels.len()];
    if p.has_global_ops() {
        // When real neural face/skin mask is active, disable crude color-space skin heuristic so
        // warm wood/walls keep 100% film character while real faces get pixel-accurate protection!
        let ctx = color::GlobalEvalContext::from_params_with_options(&p, true, !neural_skin_active);
        match quality {
            RenderQuality::Preview => {
                let lut = ColorLut3D::build_from_context(&ctx);
                lut.apply_linear_to_bgra_parallel(
                    &linear,
                    &frame.bgra_pixels,
                    &mut pixels,
                    cancel,
                )?;
            }
            RenderQuality::Full => {
                lut::apply_global_from_linear_with_context(
                    &linear,
                    &frame.bgra_pixels,
                    &mut pixels,
                    &ctx,
                    cancel,
                )?;
            }
        }

        // Pixel-accurate neural human face/skin protection (zero extra full-frame allocation!)
        if neural_skin_active
            && let Some(masks) = semantic_masks
        {
            let pre_ctx = color::GlobalEvalContext::from_params_with_options(&p, false, false);
            let w = frame.width as usize;
            let h = frame.height as usize;
            let mw = masks.width as usize;
            let mh = masks.height as usize;
            let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
            let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;
            let protect = p.film_skin_protect.clamp(0.0, 1.0);
            pixels
                .par_chunks_mut(w * 4)
                .enumerate()
                .for_each(|(y, row)| {
                    let v = y as f32 * inv_h;
                    let lin_row = &linear[y * w..(y + 1) * w];
                    for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let u = x as f32 * inv_w;
                        let mx = (u * (mw - 1) as f32).clamp(0.0, (mw - 1) as f32);
                        let my = (v * (mh - 1) as f32).clamp(0.0, (mh - 1) as f32);
                        let x0 = mx.floor() as usize;
                        let y0 = my.floor() as usize;
                        let x1 = (x0 + 1).min(mw - 1);
                        let y1 = (y0 + 1).min(mh - 1);
                        let tx = mx - x0 as f32;
                        let ty = my - y0 as f32;
                        let top = masks.skin_mask[y0 * mw + x0] * (1.0 - tx)
                            + masks.skin_mask[y0 * mw + x1] * tx;
                        let bot = masks.skin_mask[y1 * mw + x0] * (1.0 - tx)
                            + masks.skin_mask[y1 * mw + x1] * tx;
                        let sw = top + (bot - top) * ty;
                        if sw < 0.03 {
                            continue;
                        }
                        let pre = pre_ctx.eval_linear_to_srgb(lin_row[x]);
                        let alpha = (sw * protect * 0.56).clamp(0.0, 0.62);
                        let inv = 1.0 - alpha;
                        px[2] = (px[2] as f32 * inv + pre[0] * 255.0 * alpha + 0.5)
                            .clamp(0.0, 255.0) as u8;
                        px[1] = (px[1] as f32 * inv + pre[1] * 255.0 * alpha + 0.5)
                            .clamp(0.0, 255.0) as u8;
                        px[0] = (px[0] as f32 * inv + pre[2] * 255.0 * alpha + 0.5)
                            .clamp(0.0, 255.0) as u8;
                    }
                });
        }
    } else {
        // Filmic rolloff + linear -> display sRGB encoding preserving alpha
        linear
            .par_chunks(16_384)
            .zip(frame.bgra_pixels.par_chunks(16_384 * 4))
            .zip(pixels.par_chunks_mut(16_384 * 4))
            .try_for_each(|((l_chunk, o_chunk), d_chunk)| {
                if cancel.is_some_and(CancelToken::is_cancelled) {
                    return Err(AdjustError::Cancelled);
                }
                for ((lin, op), dp) in l_chunk
                    .iter()
                    .zip(o_chunk.as_chunks::<4>().0.iter())
                    .zip(d_chunk.as_chunks_mut::<4>().0.iter_mut())
                {
                    let mapped = color::filmic_rolloff_linear(*lin);
                    dp[0] = (color::linear_to_srgb_f32(mapped[2]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dp[1] = (color::linear_to_srgb_f32(mapped[1]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dp[2] = (color::linear_to_srgb_f32(mapped[0]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dp[3] = op[3];
                }
                Ok(())
            })?;
    }

    // Stage 4: Optional single-image Mertens multi-scale HDR fusion (0 cost when 0.0)
    if p.enabled_detail_grade && p.local_tone_fusion > 0.0 {
        fusion::apply_local_tone_fusion(
            &mut pixels,
            frame.width,
            frame.height,
            p.local_tone_fusion,
            quality,
            cancel,
        )?;
    }

    // Stage 4.5: Optical 3D Depth-of-Field Lens Blur (full-res guided matte + normalized halo-free bokeh)
    if p.enabled_ai_spatial
        && p.depth_blur > EPS
        && let Some(masks) = semantic_masks
        && let Some(depth) = masks.depth_field.as_deref()
    {
        depth_fx::apply_depth_lens_blur_bgra_with_options(
            &mut pixels,
            frame.width,
            frame.height,
            p.depth_blur,
            p.depth_focus,
            p.depth_natural_edge,
            source_id,
            depth,
            masks.subject_matte.as_deref(),
            quality,
            cancel,
        )?;
    }

    // Stage 5: Deterministic 3-Octave Luminance-Dependent Organic Film Grain
    if p.enabled_film && p.film_grain > EPS {
        let grain_profile = film_catalog::grain_profile_for_film(&p.film_id);
        grain::apply_film_grain_bgra(
            &mut pixels,
            frame.width,
            frame.height,
            p.film_grain,
            p.film_grain_size,
            grain_profile,
            source_id,
            cancel,
        )?;
    }

    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        bgra_pixels: Arc::new(pixels),
        source: frame.source,
        color_space: frame.color_space.clone(),
    })
}
