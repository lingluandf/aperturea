//! Lazy V2 adjustment drawer state, parameter metadata, 50-step Undo/Redo history,
//! interactive curve & HSL editing helpers, and decoupled preview vs full-res coordination.
//!
//! Critical invariant: `begin_full()` NEVER cancels an in-flight `begin_preview()` request,
//! eliminating canvas stalls / histogram desync during live slider and curve dragging.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lumaview_adjust::{
    AdjustmentParams, CancelToken, CurveChannel, CurvePoint, HslChannel, RenderQuality,
    SemanticFilmMasks, ToneCurveParams, apply_adjustments_with_context, slider_to_approx_kelvin,
};
use lumaview_codec::DecodedFrame;

const MAX_UNDO_HISTORY: usize = 50;
const HISTORY_COALESCE_WINDOW: Duration = Duration::from_millis(1200);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AdjustDrawerTab {
    #[default]
    Master,
    Library,
    Pro,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FilmFilterCategory {
    #[default]
    All,
    Kodak,
    Fujifilm,
    Leica,
    RicohPentax,
    Monochrome,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdjustmentSection {
    Light,
    Color,
    AiSpatial,
    Detail,
    Curve,
    HslSplit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CurvePreset {
    Linear,
    LightS,
    FilmFade,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliderRailStyle {
    Standard,
    TempWarmCool,
    TintGreenMagenta,
    HueRainbow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdjustmentAction {
    ToggleDrawer,
    Reset,
    SetTemperature,
    SetTint,
    SetExposure,
    SetContrast,
    SetHighlights,
    SetShadows,
    SetWhites,
    SetBlacks,
    SetClarity,
    SetDehaze,
    SetSharpen,
    SetVignette,
    SetVibrance,
    SetSaturation,
    SetLocalToneFusion,
    SetAdaptiveLutStrength,
    SetSplitShadowsHue,
    SetSplitShadowsSat,
    SetSplitHighlightsHue,
    SetSplitHighlightsSat,
    SetSplitBalance,
    SetHslHue(HslChannel),
    SetHslSat(HslChannel),
    SetHslLum(HslChannel),
    SetFilmStrength,
    SetFilmAiAdapt,
    SetFilmSkinProtect,
    SetFilmGrain,
    SetFilmGrainSize,
    SetFilmHalation,
    SetFilmBloom,
    SetDepthRelight,
    SetDepthBlur,
    SetNeuralRelight,
    SetAiDenoise,
}

#[derive(Clone, Copy, Debug)]
pub struct AdjustmentSliderSpec {
    pub action: AdjustmentAction,
    pub id: &'static str,
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub bipolar: bool,
    pub rail: SliderRailStyle,
}

impl AdjustmentSliderSpec {
    pub fn ratio_to_value(&self, ratio: f32) -> f32 {
        let t = ratio.clamp(0.0, 1.0);
        let raw = self.min + (self.max - self.min) * t;
        let quant = if self.step >= 1.0 {
            raw.round()
        } else {
            (raw / 0.05).round() * 0.05
        };
        let clamped = quant.clamp(self.min, self.max);
        if clamped.abs() < 1e-4 { 0.0 } else { clamped }
    }

    pub fn value_to_ratio(&self, value: f32) -> f32 {
        let span = (self.max - self.min).max(1e-5);
        ((value - self.min) / span).clamp(0.0, 1.0)
    }

    pub fn format_value(&self, value: f32) -> String {
        let v = if value.abs() < 1e-4 { 0.0 } else { value };
        match self.action {
            AdjustmentAction::SetTemperature => {
                let k = slider_to_approx_kelvin(v);
                if v > 0.0 {
                    format!("+{v:.0} · {k}K")
                } else if v < 0.0 {
                    format!("{v:.0} · {k}K")
                } else {
                    format!("{k}K")
                }
            }
            AdjustmentAction::SetExposure => {
                if v > 0.0 {
                    format!("+{v:.2} EV")
                } else {
                    format!("{v:.2} EV")
                }
            }
            AdjustmentAction::SetLocalToneFusion
            | AdjustmentAction::SetAdaptiveLutStrength
            | AdjustmentAction::SetFilmStrength
            | AdjustmentAction::SetFilmAiAdapt
            | AdjustmentAction::SetFilmSkinProtect => {
                format!("{:.0}%", v * 100.0)
            }
            AdjustmentAction::SetFilmGrainSize => format!("{v:.2}x"),
            AdjustmentAction::SetSplitShadowsHue | AdjustmentAction::SetSplitHighlightsHue => {
                format!("{:.0}°", v)
            }
            AdjustmentAction::SetSharpen
            | AdjustmentAction::SetSplitShadowsSat
            | AdjustmentAction::SetSplitHighlightsSat
            | AdjustmentAction::SetFilmGrain
            | AdjustmentAction::SetFilmHalation
            | AdjustmentAction::SetFilmBloom
            | AdjustmentAction::SetDepthBlur
            | AdjustmentAction::SetNeuralRelight
            | AdjustmentAction::SetAiDenoise => format!("{v:.0}"),
            _ => {
                if v > 0.0 {
                    format!("+{v:.0}")
                } else {
                    format!("{v:.0}")
                }
            }
        }
    }
}

/// Core photography-first Light & Tone sliders (all 6 visible on 1 screen with zero scrolling!).
pub const LIGHT_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetExposure,
        id: "adj-exposure",
        label: "曝光",
        min: -4.0,
        max: 4.0,
        step: 0.25,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetContrast,
        id: "adj-contrast",
        label: "对比度",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetHighlights,
        id: "adj-highlights",
        label: "高光",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetShadows,
        id: "adj-shadows",
        label: "阴影",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetWhites,
        id: "adj-whites",
        label: "白色色阶",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetBlacks,
        id: "adj-blacks",
        label: "黑色色阶",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
];

/// White Balance & Color Vitality sliders.
pub const COLOR_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetTemperature,
        id: "adj-temperature",
        label: "色温",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::TempWarmCool,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetTint,
        id: "adj-tint",
        label: "色调",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::TintGreenMagenta,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetVibrance,
        id: "adj-vibrance",
        label: "自然饱和度",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSaturation,
        id: "adj-saturation",
        label: "饱和度",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
];

pub const AI_SPATIAL_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetDepthRelight,
        id: "adj-depth-relight",
        label: "3D 立体打光",
        min: -50.0,
        max: 50.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetDepthBlur,
        id: "adj-depth-blur",
        label: "光学景深虚化",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetNeuralRelight,
        id: "adj-neural-relight",
        label: "AI 暗光重构",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetAiDenoise,
        id: "adj-ai-denoise",
        label: "NPU AI 降噪",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
];

pub const DETAIL_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetClarity,
        id: "adj-clarity",
        label: "清晰度",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetDehaze,
        id: "adj-dehaze",
        label: "去朦胧",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSharpen,
        id: "adj-sharpen",
        label: "边缘锐化",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetVignette,
        id: "adj-vignette",
        label: "光学暗角",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetLocalToneFusion,
        id: "adj-local-tone-fusion",
        label: "逆光 HDR 融合",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
];

pub const SPLIT_TONING_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSplitShadowsHue,
        id: "adj-split-sh-hue",
        label: "阴影色相",
        min: 0.0,
        max: 360.0,
        step: 10.0,
        bipolar: false,
        rail: SliderRailStyle::HueRainbow,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSplitShadowsSat,
        id: "adj-split-sh-sat",
        label: "阴影饱和",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSplitHighlightsHue,
        id: "adj-split-hi-hue",
        label: "高光色相",
        min: 0.0,
        max: 360.0,
        step: 10.0,
        bipolar: false,
        rail: SliderRailStyle::HueRainbow,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSplitHighlightsSat,
        id: "adj-split-hi-sat",
        label: "高光饱和",
        min: 0.0,
        max: 100.0,
        step: 5.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetSplitBalance,
        id: "adj-split-balance",
        label: "冷暖平衡",
        min: -100.0,
        max: 100.0,
        step: 5.0,
        bipolar: true,
        rail: SliderRailStyle::Standard,
    },
];

pub const FILM_OPTICS_SLIDERS: &[AdjustmentSliderSpec] = &[
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmStrength,
        id: "adj-film-strength",
        label: "滤镜强度",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmAiAdapt,
        id: "adj-film-ai-adapt",
        label: "AI 画面自适应",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmSkinProtect,
        id: "adj-film-skin-protect",
        label: "真·肤色保护",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmGrain,
        id: "adj-film-grain",
        label: "胶片颗粒",
        min: 0.0,
        max: 100.0,
        step: 4.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmGrainSize,
        id: "adj-film-grain-size",
        label: "颗粒粗细",
        min: 0.5,
        max: 2.0,
        step: 0.05,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmHalation,
        id: "adj-film-halation",
        label: "高光红晕",
        min: 0.0,
        max: 100.0,
        step: 4.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
    AdjustmentSliderSpec {
        action: AdjustmentAction::SetFilmBloom,
        id: "adj-film-bloom",
        label: "高光柔焦",
        min: 0.0,
        max: 100.0,
        step: 4.0,
        bipolar: false,
        rail: SliderRailStyle::Standard,
    },
];

pub fn hsl_sliders_for(channel: HslChannel) -> [AdjustmentSliderSpec; 3] {
    [
        AdjustmentSliderSpec {
            action: AdjustmentAction::SetHslHue(channel),
            id: "adj-hsl-hue",
            label: "色相",
            min: -100.0,
            max: 100.0,
            step: 5.0,
            bipolar: true,
            rail: SliderRailStyle::Standard,
        },
        AdjustmentSliderSpec {
            action: AdjustmentAction::SetHslSat(channel),
            id: "adj-hsl-sat",
            label: "饱和度",
            min: -100.0,
            max: 100.0,
            step: 5.0,
            bipolar: true,
            rail: SliderRailStyle::Standard,
        },
        AdjustmentSliderSpec {
            action: AdjustmentAction::SetHslLum(channel),
            id: "adj-hsl-lum",
            label: "明度",
            min: -100.0,
            max: 100.0,
            step: 5.0,
            bipolar: true,
            rail: SliderRailStyle::Standard,
        },
    ]
}

impl AdjustmentAction {
    pub fn spec(self) -> Option<AdjustmentSliderSpec> {
        match self {
            Self::SetHslHue(ch) => Some(hsl_sliders_for(ch)[0]),
            Self::SetHslSat(ch) => Some(hsl_sliders_for(ch)[1]),
            Self::SetHslLum(ch) => Some(hsl_sliders_for(ch)[2]),
            _ => LIGHT_SLIDERS
                .iter()
                .chain(COLOR_SLIDERS.iter())
                .chain(AI_SPATIAL_SLIDERS.iter())
                .chain(DETAIL_SLIDERS.iter())
                .chain(SPLIT_TONING_SLIDERS.iter())
                .chain(FILM_OPTICS_SLIDERS.iter())
                .find(|s| s.action == self)
                .copied(),
        }
    }

    pub fn value_from(self, p: &AdjustmentParams) -> f32 {
        match self {
            Self::SetTemperature => p.temperature,
            Self::SetTint => p.tint,
            Self::SetExposure => p.exposure,
            Self::SetContrast => p.contrast,
            Self::SetHighlights => p.highlights,
            Self::SetShadows => p.shadows,
            Self::SetWhites => p.whites,
            Self::SetBlacks => p.blacks,
            Self::SetClarity => p.clarity,
            Self::SetDehaze => p.dehaze,
            Self::SetSharpen => p.sharpen,
            Self::SetVignette => p.vignette,
            Self::SetVibrance => p.vibrance,
            Self::SetSaturation => p.saturation,
            Self::SetLocalToneFusion => p.local_tone_fusion,
            Self::SetAdaptiveLutStrength => p.adaptive_lut_strength,
            Self::SetSplitShadowsHue => p.split_toning.shadows_hue,
            Self::SetSplitShadowsSat => p.split_toning.shadows_sat,
            Self::SetSplitHighlightsHue => p.split_toning.highlights_hue,
            Self::SetSplitHighlightsSat => p.split_toning.highlights_sat,
            Self::SetSplitBalance => p.split_toning.balance,
            Self::SetHslHue(ch) => p.hsl.band(ch).hue,
            Self::SetHslSat(ch) => p.hsl.band(ch).saturation,
            Self::SetHslLum(ch) => p.hsl.band(ch).luminance,
            Self::SetFilmStrength => p.film_strength,
            Self::SetFilmAiAdapt => p.film_ai_adapt,
            Self::SetFilmSkinProtect => p.film_skin_protect,
            Self::SetFilmGrain => p.film_grain,
            Self::SetFilmGrainSize => p.film_grain_size,
            Self::SetFilmHalation => p.film_halation,
            Self::SetFilmBloom => p.film_bloom,
            Self::SetDepthRelight => p.depth_relight,
            Self::SetDepthBlur => p.depth_blur,
            Self::SetNeuralRelight => p.neural_relight,
            Self::SetAiDenoise => p.ai_denoise,
            Self::ToggleDrawer | Self::Reset => 0.0,
        }
    }

    pub fn default_reset_value(self) -> f32 {
        match self {
            Self::SetFilmStrength | Self::SetFilmGrainSize => 1.0,
            Self::SetFilmAiAdapt => 0.75,
            Self::SetFilmSkinProtect => 0.55,
            _ => 0.0,
        }
    }

    /// Heavy neural/spatial sliders that scrub smoothly at 120fps and render cleanly on mouse release
    /// so dragging never stutters (`光学景深虚化` / `AI 暗光重构` / `NPU AI 降噪`).
    pub fn defers_render_until_release(self) -> bool {
        matches!(
            self,
            Self::SetDepthBlur | Self::SetNeuralRelight | Self::SetAiDenoise
        )
    }

    pub fn is_modified(self, p: &AdjustmentParams) -> bool {
        match self {
            Self::SetSplitShadowsHue => {
                p.split_toning.shadows_sat > 1e-4 && p.split_toning.shadows_hue.abs() > 1e-4
            }
            Self::SetSplitHighlightsHue => {
                p.split_toning.highlights_sat > 1e-4 && p.split_toning.highlights_hue.abs() > 1e-4
            }
            _ => (self.value_from(p) - self.default_reset_value()).abs() > 1e-4,
        }
    }

    pub fn history_tag(self) -> u32 {
        match self {
            Self::SetTemperature => 1,
            Self::SetTint => 2,
            Self::SetExposure => 3,
            Self::SetContrast => 4,
            Self::SetHighlights => 5,
            Self::SetShadows => 6,
            Self::SetWhites => 7,
            Self::SetBlacks => 8,
            Self::SetClarity => 9,
            Self::SetDehaze => 10,
            Self::SetSharpen => 11,
            Self::SetVignette => 12,
            Self::SetVibrance => 13,
            Self::SetSaturation => 14,
            Self::SetLocalToneFusion => 15,
            Self::SetAdaptiveLutStrength => 16,
            Self::SetSplitShadowsHue => 17,
            Self::SetSplitShadowsSat => 18,
            Self::SetSplitHighlightsHue => 19,
            Self::SetSplitHighlightsSat => 20,
            Self::SetSplitBalance => 21,
            Self::SetHslHue(ch) => 100 + (ch as u32) * 3,
            Self::SetHslSat(ch) => 101 + (ch as u32) * 3,
            Self::SetHslLum(ch) => 102 + (ch as u32) * 3,
            Self::SetFilmStrength => 201,
            Self::SetFilmAiAdapt => 202,
            Self::SetFilmSkinProtect => 203,
            Self::SetFilmGrain => 204,
            Self::SetFilmGrainSize => 205,
            Self::SetFilmHalation => 206,
            Self::SetFilmBloom => 207,
            Self::SetDepthRelight => 301,
            Self::SetDepthBlur => 302,
            Self::SetNeuralRelight => 303,
            Self::SetAiDenoise => 304,
            Self::ToggleDrawer | Self::Reset => 0,
        }
    }
}

#[derive(Debug)]
pub struct AdjustmentRequest {
    pub generation: u64,
    pub params: AdjustmentParams,
    semantic_masks: Option<Arc<SemanticFilmMasks>>,
    token: CancelToken,
}

impl AdjustmentRequest {
    pub fn render(
        &self,
        frame: &DecodedFrame,
    ) -> Result<DecodedFrame, lumaview_adjust::AdjustError> {
        apply_adjustments_with_context(
            frame,
            &self.params,
            RenderQuality::Preview,
            self.semantic_masks.as_deref(),
            Some(&self.token),
        )
    }

    pub fn render_full(
        &self,
        frame: &DecodedFrame,
    ) -> Result<DecodedFrame, lumaview_adjust::AdjustError> {
        apply_adjustments_with_context(
            frame,
            &self.params,
            RenderQuality::Full,
            self.semantic_masks.as_deref(),
            Some(&self.token),
        )
    }

    pub fn params(&self) -> &AdjustmentParams {
        &self.params
    }

    pub fn cancel_token(&self) -> &CancelToken {
        &self.token
    }
}

#[derive(Debug)]
pub struct AdjustmentController {
    open: bool,
    params: AdjustmentParams,
    preview_generation: u64,
    preview_token: Option<CancelToken>,
    full_generation: u64,
    full_token: Option<CancelToken>,
    comparing_original: bool,
    rendering_full: bool,

    // 50-step Undo/Redo stack
    history: Vec<AdjustmentParams>,
    history_index: usize,
    last_coalesce: Option<(u32, Instant)>,

    // Plan-A Humane 3-Tab Drawer UI state (only Light open by default so all 6 core sliders fit 1 screen!)
    pub sec_light_open: bool,
    pub sec_color_open: bool,
    pub sec_ai_spatial_open: bool,
    pub sec_detail_open: bool,
    pub sec_curve_open: bool,
    pub sec_hsl_open: bool,
    pub active_curve_channel: CurveChannel,
    pub active_hsl_channel: HslChannel,
    pub wb_eyedropper_active: bool,
    pub ai_in_flight: bool,
    pub ai_summary: Option<String>,
    pub ai_warnings: Vec<String>,
    pub ai_style_preset_idx: usize,
    pub active_tab: AdjustDrawerTab,
    pub film_category: FilmFilterCategory,
    /// Expandable secondary film optics (`颗粒 / 红晕 / 柔焦 / 肤色保护`) inside pinned filter bar.
    pub optics_expanded: bool,
    /// Expandable Cloud Vision prompt drawer inside `AI 大师` tab.
    pub cloud_prompt_expanded: bool,
    /// Upward popover above single-row footer for export path & format selection.
    pub export_popover_open: bool,
    /// Tracks whether the current edit came untouched from an **「AI 大师滤镜」** preset
    /// (cleared automatically when user edits manual Pro sliders or picks a Custom filter).
    pub active_master_stock: Option<String>,
    semantic_masks: Option<Arc<SemanticFilmMasks>>,
}

impl Default for AdjustmentController {
    fn default() -> Self {
        Self {
            open: false,
            params: AdjustmentParams::default(),
            preview_generation: 0,
            preview_token: None,
            full_generation: 0,
            full_token: None,
            comparing_original: false,
            rendering_full: false,
            history: vec![AdjustmentParams::default()],
            history_index: 0,
            last_coalesce: None,
            sec_light_open: true,
            sec_color_open: false,
            sec_ai_spatial_open: false,
            sec_detail_open: false,
            sec_curve_open: false,
            sec_hsl_open: false,
            active_curve_channel: CurveChannel::Luma,
            active_hsl_channel: HslChannel::Orange,
            wb_eyedropper_active: false,
            ai_in_flight: false,
            ai_summary: None,
            ai_warnings: Vec::new(),
            ai_style_preset_idx: 0,
            active_tab: AdjustDrawerTab::Master,
            film_category: FilmFilterCategory::All,
            optics_expanded: false,
            cloud_prompt_expanded: false,
            export_popover_open: false,
            active_master_stock: None,
            semantic_masks: None,
        }
    }
}

impl AdjustmentController {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.comparing_original = false;
            self.wb_eyedropper_active = false;
            self.export_popover_open = false;
        }
    }

    pub fn params(&self) -> &AdjustmentParams {
        &self.params
    }

    pub fn is_comparing_original(&self) -> bool {
        self.comparing_original
    }

    pub fn set_comparing_original(&mut self, comparing: bool) {
        self.comparing_original = comparing;
    }

    pub fn is_rendering_full(&self) -> bool {
        self.rendering_full
    }

    pub fn set_rendering_full(&mut self, busy: bool) {
        self.rendering_full = busy;
    }

    fn record_history(&mut self, coalesce_tag: Option<u32>) {
        let clamped = self.params.clamped();
        if self.history.get(self.history_index) == Some(&clamped) {
            return;
        }
        let now = Instant::now();
        if let Some(tag) = coalesce_tag
            && let Some((prev_tag, prev_time)) = self.last_coalesce
            && prev_tag == tag
            && now.saturating_duration_since(prev_time) < HISTORY_COALESCE_WINDOW
            && self.history_index > 0
            && self.history_index + 1 == self.history.len()
        {
            self.history[self.history_index] = clamped;
            self.last_coalesce = Some((tag, now));
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(clamped);
        if self.history.len() > MAX_UNDO_HISTORY {
            self.history.remove(0);
        }
        self.history_index = self.history.len() - 1;
        self.last_coalesce = coalesce_tag.map(|t| (t, now));
    }

    pub fn can_undo(&self) -> bool {
        self.history_index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    pub fn undo(&mut self) -> bool {
        if !self.can_undo() {
            return false;
        }
        self.history_index -= 1;
        self.params = self.history[self.history_index].clone();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.last_coalesce = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        if !self.can_redo() {
            return false;
        }
        self.history_index += 1;
        self.params = self.history[self.history_index].clone();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.last_coalesce = None;
        true
    }

    pub fn set_params(&mut self, params: AdjustmentParams) {
        self.params = params.clamped();
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn set_white_balance(&mut self, temperature: f32, tint: f32) {
        self.params.temperature = temperature;
        self.params.tint = tint;
        self.params.enabled_basic = true;
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.wb_eyedropper_active = false;
        self.active_master_stock = None;
        self.record_history(None);
    }

    /// Synchronizes state to a newly navigated photo, cancelling all stale preview/full renders.
    pub fn sync_for_photo(&mut self, params: AdjustmentParams) {
        if let Some(token) = &self.preview_token {
            token.cancel();
        }
        if let Some(token) = &self.full_token {
            token.cancel();
        }
        self.preview_token = None;
        self.full_token = None;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.full_generation = self.full_generation.wrapping_add(1);
        self.params = params.clamped();
        self.history.clear();
        self.history.push(self.params.clone());
        self.history_index = 0;
        self.last_coalesce = None;
        self.comparing_original = false;
        self.rendering_full = false;
        self.wb_eyedropper_active = false;
        self.ai_in_flight = false;
        self.ai_summary = None;
        self.ai_warnings.clear();
        self.active_master_stock = None;
        self.export_popover_open = false;
    }

    pub fn dispatch(&mut self, action: AdjustmentAction, value: f32) {
        if matches!(action, AdjustmentAction::ToggleDrawer) {
            self.set_open(!self.open);
            return;
        }
        if matches!(action, AdjustmentAction::Reset) {
            self.params = AdjustmentParams::default();
            self.comparing_original = false;
            self.ai_summary = None;
            self.ai_warnings.clear();
            self.active_master_stock = None;
            self.record_history(None);
            return;
        }
        // Editing any manual Pro parameter detaches from locked AI Master preset state so
        // subsequent Custom filter swaps preserve the user's own manual edits cleanly.
        if !matches!(
            action,
            AdjustmentAction::SetFilmStrength
                | AdjustmentAction::SetFilmAiAdapt
                | AdjustmentAction::SetFilmSkinProtect
                | AdjustmentAction::SetFilmGrain
                | AdjustmentAction::SetFilmGrainSize
                | AdjustmentAction::SetFilmHalation
                | AdjustmentAction::SetFilmBloom
        ) {
            self.active_master_stock = None;
        }
        self.comparing_original = false;
        let p = &mut self.params;
        match action {
            AdjustmentAction::SetTemperature => {
                p.temperature = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetTint => {
                p.tint = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetExposure => {
                p.exposure = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetContrast => {
                p.contrast = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetHighlights => {
                p.highlights = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetShadows => {
                p.shadows = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetWhites => {
                p.whites = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetBlacks => {
                p.blacks = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetVibrance => {
                p.vibrance = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetSaturation => {
                p.saturation = value;
                p.enabled_basic = true;
            }
            AdjustmentAction::SetClarity => {
                p.clarity = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetDehaze => {
                p.dehaze = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetSharpen => {
                p.sharpen = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetVignette => {
                p.vignette = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetLocalToneFusion => {
                p.local_tone_fusion = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetAdaptiveLutStrength => {
                p.adaptive_lut_strength = value;
            }
            AdjustmentAction::SetSplitShadowsHue => {
                p.split_toning.shadows_hue = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetSplitShadowsSat => {
                p.split_toning.shadows_sat = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetSplitHighlightsHue => {
                p.split_toning.highlights_hue = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetSplitHighlightsSat => {
                p.split_toning.highlights_sat = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetSplitBalance => {
                p.split_toning.balance = value;
                p.enabled_detail_grade = true;
            }
            AdjustmentAction::SetHslHue(ch) => {
                p.hsl.band_mut(ch).hue = value;
                p.enabled_hsl = true;
            }
            AdjustmentAction::SetHslSat(ch) => {
                p.hsl.band_mut(ch).saturation = value;
                p.enabled_hsl = true;
            }
            AdjustmentAction::SetHslLum(ch) => {
                p.hsl.band_mut(ch).luminance = value;
                p.enabled_hsl = true;
            }
            AdjustmentAction::SetFilmStrength => {
                p.film_strength = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmAiAdapt => {
                p.film_ai_adapt = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmSkinProtect => {
                p.film_skin_protect = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmGrain => {
                p.film_grain = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmGrainSize => {
                p.film_grain_size = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmHalation => {
                p.film_halation = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetFilmBloom => {
                p.film_bloom = value;
                p.enabled_film = true;
            }
            AdjustmentAction::SetDepthRelight => {
                p.depth_relight = value;
                p.enabled_ai_spatial = true;
            }
            AdjustmentAction::SetDepthBlur => {
                p.depth_blur = value;
                p.enabled_ai_spatial = true;
            }
            AdjustmentAction::SetNeuralRelight => {
                p.neural_relight = value;
                p.enabled_ai_spatial = true;
            }
            AdjustmentAction::SetAiDenoise => {
                p.ai_denoise = value;
                p.enabled_ai_spatial = true;
            }
            AdjustmentAction::ToggleDrawer | AdjustmentAction::Reset => unreachable!(),
        }
        self.params = self.params.clamped();
        self.record_history(Some(action.history_tag()));
    }

    pub fn set_semantic_masks(&mut self, masks: Option<Arc<SemanticFilmMasks>>) {
        self.semantic_masks = masks;
    }

    pub fn semantic_masks(&self) -> Option<Arc<SemanticFilmMasks>> {
        self.semantic_masks.clone()
    }

    pub fn clear_film(&mut self) {
        if self.active_master_stock.is_some() {
            // Returning to Original from an untouched AI Master Filter restores clean original photo
            self.params = AdjustmentParams::default();
            self.ai_summary = None;
            self.ai_warnings.clear();
            self.active_master_stock = None;
        } else {
            self.params.film_id.clear();
            self.params.film_strength = 1.0;
            self.params.film_grain = 0.0;
            self.params.film_grain_size = 1.0;
            self.params.film_halation = 0.0;
            self.params.film_bloom = 0.0;
            self.params.enabled_film = true;
            self.params = self.params.clamped();
        }
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn toggle_film_enabled(&mut self) {
        self.params.enabled_film = !self.params.enabled_film;
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn nudge(&mut self, action: AdjustmentAction, delta: f32) {
        if matches!(
            action,
            AdjustmentAction::ToggleDrawer | AdjustmentAction::Reset
        ) {
            return;
        }
        let current = action.value_from(&self.params);
        self.dispatch(action, current + delta);
    }

    pub fn set_depth_focus(&mut self, focus: f32) {
        self.params.depth_focus = if focus < 0.0 { -1.0 } else { focus.clamp(0.0, 1.0) };
        self.params.enabled_ai_spatial = true;
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn set_depth_natural_edge(&mut self, natural: bool) {
        self.params.depth_natural_edge = natural;
        self.params.enabled_ai_spatial = true;
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn toggle_section_enabled(&mut self, section: AdjustmentSection) {
        match section {
            AdjustmentSection::Light | AdjustmentSection::Color => {
                self.params.enabled_basic = !self.params.enabled_basic;
            }
            AdjustmentSection::AiSpatial => {
                self.params.enabled_ai_spatial = !self.params.enabled_ai_spatial;
            }
            AdjustmentSection::Curve => self.params.enabled_curve = !self.params.enabled_curve,
            AdjustmentSection::HslSplit => {
                let next = !(self.params.enabled_hsl && self.params.enabled_detail_grade);
                self.params.enabled_hsl = next;
            }
            AdjustmentSection::Detail => {
                self.params.enabled_detail_grade = !self.params.enabled_detail_grade;
            }
        }
        self.comparing_original = false;
        self.record_history(None);
    }

    pub fn section_enabled(&self, section: AdjustmentSection) -> bool {
        match section {
            AdjustmentSection::Light | AdjustmentSection::Color => self.params.enabled_basic,
            AdjustmentSection::AiSpatial => self.params.enabled_ai_spatial,
            AdjustmentSection::Curve => self.params.enabled_curve,
            AdjustmentSection::HslSplit => self.params.enabled_hsl,
            AdjustmentSection::Detail => self.params.enabled_detail_grade,
        }
    }

    pub fn section_has_edits(&self, section: AdjustmentSection) -> bool {
        let p = &self.params;
        match section {
            AdjustmentSection::Light => LIGHT_SLIDERS.iter().any(|s| s.action.is_modified(p)),
            AdjustmentSection::Color => COLOR_SLIDERS.iter().any(|s| s.action.is_modified(p)),
            AdjustmentSection::AiSpatial => {
                AI_SPATIAL_SLIDERS.iter().any(|s| s.action.is_modified(p))
            }
            AdjustmentSection::Detail => DETAIL_SLIDERS.iter().any(|s| s.action.is_modified(p)),
            AdjustmentSection::Curve => !p.tone_curve.is_identity(),
            AdjustmentSection::HslSplit => !p.hsl.is_identity() || !p.split_toning.is_identity(),
        }
    }

    pub fn reset_section(&mut self, section: AdjustmentSection) {
        let def = AdjustmentParams::default();
        match section {
            AdjustmentSection::Light => {
                self.params.exposure = def.exposure;
                self.params.contrast = def.contrast;
                self.params.highlights = def.highlights;
                self.params.shadows = def.shadows;
                self.params.whites = def.whites;
                self.params.blacks = def.blacks;
            }
            AdjustmentSection::Color => {
                self.params.temperature = def.temperature;
                self.params.tint = def.tint;
                self.params.vibrance = def.vibrance;
                self.params.saturation = def.saturation;
            }
            AdjustmentSection::AiSpatial => {
                self.params.depth_relight = def.depth_relight;
                self.params.depth_blur = def.depth_blur;
                self.params.depth_focus = def.depth_focus;
                self.params.depth_natural_edge = def.depth_natural_edge;
                self.params.neural_relight = def.neural_relight;
                self.params.ai_denoise = def.ai_denoise;
                self.params.enabled_ai_spatial = true;
            }
            AdjustmentSection::Curve => {
                self.params.tone_curve = ToneCurveParams::default();
                self.params.enabled_curve = true;
            }
            AdjustmentSection::HslSplit => {
                self.params.hsl = def.hsl;
                self.params.split_toning = def.split_toning;
                self.params.enabled_hsl = true;
            }
            AdjustmentSection::Detail => {
                self.params.clarity = def.clarity;
                self.params.dehaze = def.dehaze;
                self.params.sharpen = def.sharpen;
                self.params.vignette = def.vignette;
                self.params.local_tone_fusion = def.local_tone_fusion;
                self.params.adaptive_lut_strength = def.adaptive_lut_strength;
                self.params.enabled_detail_grade = true;
            }
        }
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.record_history(None);
    }

    pub fn apply_curve_preset(&mut self, preset: CurvePreset) {
        let ch = self.active_curve_channel;
        let pts = match preset {
            CurvePreset::Linear => vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(1.0, 1.0)],
            CurvePreset::LightS => vec![
                CurvePoint::new(0.0, 0.0),
                CurvePoint::new(0.25, 0.21),
                CurvePoint::new(0.50, 0.50),
                CurvePoint::new(0.75, 0.79),
                CurvePoint::new(1.0, 1.0),
            ],
            CurvePreset::FilmFade => vec![
                CurvePoint::new(0.0, 0.06),
                CurvePoint::new(0.22, 0.20),
                CurvePoint::new(0.55, 0.57),
                CurvePoint::new(0.82, 0.84),
                CurvePoint::new(1.0, 0.96),
            ],
        };
        *self.params.tone_curve.channel_mut(ch) = pts;
        self.params.enabled_curve = true;
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.record_history(None);
    }

    /// Finds an existing curve point within `radius` (normalized 0..1) or inserts a new one,
    /// returning the active point index for smooth dragging.
    pub fn pick_or_add_curve_point(&mut self, x: f32, y: f32) -> usize {
        let ch = self.active_curve_channel;
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);
        let pts = self.params.tone_curve.channel(ch);
        for (idx, pt) in pts.iter().enumerate() {
            let dist = (pt.x - x).hypot(pt.y - y);
            if dist < 0.07 {
                return idx;
            }
        }
        let mut next = pts.to_vec();
        if next.len() < lumaview_adjust::curve::MAX_CURVE_POINTS {
            next.push(CurvePoint::new(x, y));
            next.sort_by(|a, b| a.x.total_cmp(&b.x));
        }
        let found = next
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1.x - x).abs().total_cmp(&(b.1.x - x).abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        *self.params.tone_curve.channel_mut(ch) = next;
        self.params.enabled_curve = true;
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.record_history(Some(900 + ch as u32));
        found.min(self.params.tone_curve.channel(ch).len().saturating_sub(1))
    }

    /// Moves curve point `idx` smoothly while keeping interior points strictly ordered in X.
    pub fn move_curve_point(&mut self, idx: usize, x: f32, y: f32) -> bool {
        let ch = self.active_curve_channel;
        let len = self.params.tone_curve.channel(ch).len();
        if idx >= len {
            return false;
        }
        let pts = self.params.tone_curve.channel_mut(ch);
        let new_y = y.clamp(0.0, 1.0);
        let new_x = if idx == 0 {
            x.clamp(0.0, (pts[1].x - 0.025).max(0.0))
        } else if idx + 1 == len {
            x.clamp((pts[len - 2].x + 0.025).min(1.0), 1.0)
        } else {
            x.clamp(pts[idx - 1].x + 0.025, pts[idx + 1].x - 0.025)
        };
        if (pts[idx].x - new_x).abs() < 1e-4 && (pts[idx].y - new_y).abs() < 1e-4 {
            return false;
        }
        pts[idx] = CurvePoint::new(new_x, new_y);
        self.params.enabled_curve = true;
        self.comparing_original = false;
        self.active_master_stock = None;
        self.record_history(Some(900 + ch as u32));
        true
    }

    /// Deletes an interior curve control point (endpoints reset to default 0/1 instead of deleting).
    pub fn remove_curve_point_near(&mut self, x: f32, y: f32) -> bool {
        let ch = self.active_curve_channel;
        let pts = self.params.tone_curve.channel_mut(ch);
        let mut best: Option<(usize, f32)> = None;
        for (i, pt) in pts.iter().enumerate() {
            let d = (pt.x - x).hypot(pt.y - y);
            if d < 0.08 && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        let Some((idx, _)) = best else {
            return false;
        };
        let len = pts.len();
        if idx == 0 {
            pts[0] = CurvePoint::new(0.0, 0.0);
        } else if idx + 1 == len {
            pts[len - 1] = CurvePoint::new(1.0, 1.0);
        } else if len > 2 {
            pts.remove(idx);
        }
        self.params = self.params.clamped();
        self.comparing_original = false;
        self.active_master_stock = None;
        self.record_history(None);
        true
    }

    /// Starts a live preview render request (cancels ONLY previous preview, NEVER full-res).
    pub fn begin_preview(&mut self) -> AdjustmentRequest {
        if let Some(token) = &self.preview_token {
            token.cancel();
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let token = CancelToken::new();
        self.preview_token = Some(token.clone());
        AdjustmentRequest {
            generation: self.preview_generation,
            params: self.params.clone(),
            semantic_masks: self.semantic_masks.clone(),
            token,
        }
    }

    /// Starts a background full-resolution render request (cancels ONLY previous full-res,
    /// NEVER cancelling an in-flight live preview!).
    pub fn begin_full(&mut self) -> AdjustmentRequest {
        if let Some(token) = &self.full_token {
            token.cancel();
        }
        self.full_generation = self.full_generation.wrapping_add(1);
        let token = CancelToken::new();
        self.full_token = Some(token.clone());
        AdjustmentRequest {
            generation: self.full_generation,
            params: self.params.clone(),
            semantic_masks: self.semantic_masks.clone(),
            token,
        }
    }

    pub fn cancel_preview_if_running(&self) -> bool {
        if let Some(token) = &self.preview_token
            && !token.is_cancelled()
        {
            token.cancel();
            return true;
        }
        false
    }

    pub fn cancel_full(&mut self) {
        if let Some(token) = &self.full_token {
            token.cancel();
        }
        self.full_token = None;
        self.full_generation = self.full_generation.wrapping_add(1);
        self.rendering_full = false;
    }

    pub fn accepts_preview(&self, generation: u64) -> bool {
        generation == self.preview_generation
    }

    pub fn accepts_full(&self, generation: u64) -> bool {
        generation == self.full_generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_and_full_requests_are_decoupled_and_never_cancel_each_other() {
        let mut c = AdjustmentController::default();
        let p1 = c.begin_preview();
        let f1 = c.begin_full();
        assert!(
            !p1.token.is_cancelled(),
            "begin_full must NEVER cancel an active live preview!"
        );
        assert!(!f1.token.is_cancelled());
        assert!(c.accepts_preview(p1.generation));
        assert!(c.accepts_full(f1.generation));

        let p2 = c.begin_preview();
        assert!(p1.token.is_cancelled());
        assert!(!p2.token.is_cancelled());
        assert!(!f1.token.is_cancelled());
    }

    #[test]
    fn actions_are_clamped_and_undo_redo_works() {
        let mut c = AdjustmentController::default();
        c.dispatch(AdjustmentAction::SetExposure, 99.0);
        assert_eq!(c.params().exposure, 4.0);
        assert!(c.can_undo());
        c.dispatch(AdjustmentAction::SetContrast, 35.0);
        assert_eq!(c.params().contrast, 35.0);
        assert!(c.undo());
        assert_eq!(c.params().contrast, 0.0);
        assert_eq!(c.params().exposure, 4.0);
        assert!(c.redo());
        assert_eq!(c.params().contrast, 35.0);
        c.dispatch(AdjustmentAction::Reset, 0.0);
        assert_eq!(*c.params(), AdjustmentParams::default());
    }

    #[test]
    fn all_sliders_roundtrip_ratios() {
        for spec in LIGHT_SLIDERS
            .iter()
            .chain(COLOR_SLIDERS.iter())
            .chain(DETAIL_SLIDERS.iter())
            .chain(SPLIT_TONING_SLIDERS.iter())
        {
            let neutral = spec.ratio_to_value(if spec.bipolar { 0.5 } else { 0.0 });
            assert_eq!(neutral, 0.0, "neutral ratio mismatch for {}", spec.id);
            let hi = spec.ratio_to_value(1.0);
            assert_eq!(hi, spec.max, "max ratio mismatch for {}", spec.id);
        }
    }
}
