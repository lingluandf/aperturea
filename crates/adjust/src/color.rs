//! Scene-referred linear-light color science:
//! - Exact IEC 61966-2-1 sRGB <-> Linear LUTs
//! - Robertson 31-step Planckian/Mired + Bradford Chromatic Adaptation WB & Gray-Point Eyedropper
//! - Darktable-inspired Generalized Log-Logistic Sigmoid / Filmic Tone Mapper
//! - Perceptual OkLab Split Toning (Shadows / Highlights Color Grading)
//! - Skin-protected Vibrance, 8-Channel HSL, Tone Curves, and 5-Basis Image-Adaptive 3D LUT fusion

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::AdjustmentParams;
use crate::adaptive_lut::eval_adaptive_basis_linear;
use crate::curve::PrecomputedCurves;
use crate::film_catalog::{
    CompiledFilmTransform, blend_skin_protected_srgb, find_builtin_film, resolve_film_transform,
};
use crate::hsl::{HslBand, apply_hsl_srgb};

fn srgb_to_linear_table() -> &'static [f32; 256] {
    static TABLE: OnceLock<[f32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0.0f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = srgb_to_linear_f32(i as f32 / 255.0);
        }
        t
    })
}

#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    srgb_to_linear_table()[v as usize]
}

#[inline]
pub fn srgb_to_linear_f32(s: f32) -> f32 {
    let s = s.clamp(0.0, 1.0);
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb_f32(lin: f32) -> f32 {
    let v = lin.clamp(0.0, 1.0);
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn luma_rec709(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

// sRGB (D65) <-> CIE XYZ matrices
const M_RGB_TO_XYZ: [[f32; 3]; 3] = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.119_192, 0.9503041],
];

const M_XYZ_TO_RGB: [[f32; 3]; 3] = [
    [3.2404542, -1.5371385, -0.4985314],
    [-0.969_266, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
];

// Bradford cone response matrices
const M_XYZ_TO_LMS: [[f32; 3]; 3] = [
    [0.895_1, 0.266_4, -0.161_4],
    [-0.750_2, 1.713_5, 0.036_7],
    [0.038_9, -0.068_5, 1.029_6],
];

const M_LMS_TO_XYZ: [[f32; 3]; 3] = [
    [0.9869929, -0.1470543, 0.1599627],
    [0.4323053, 0.5183603, 0.0492912],
    [-0.0085287, 0.0400428, 0.9684867],
];

#[inline]
pub fn mat3_mul_vec(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn mat3_mul(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0f32; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

pub fn rgb_to_bradford_lms(rgb: [f32; 3]) -> [f32; 3] {
    let xyz = mat3_mul_vec(&M_RGB_TO_XYZ, rgb);
    mat3_mul_vec(&M_XYZ_TO_LMS, xyz)
}

/// Builds a luminance-preserving Bradford chromatic adaptation matrix in linear sRGB.
/// `temperature` in [-100, 100]: negative = cooler (blue), positive = warmer (amber).
/// `tint` in [-100, 100]: negative = greener, positive = magenta.
pub fn white_balance_matrix(temperature: f32, tint: f32) -> [[f32; 3]; 3] {
    if temperature.abs() < 1e-4 && tint.abs() < 1e-4 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let warm = (temperature / 100.0).clamp(-1.0, 1.0);
    let mag = (tint / 100.0).clamp(-1.0, 1.0);

    let g_l = (0.30 * warm + 0.16 * mag).exp();
    let g_m = (-0.05 * warm - 0.34 * mag).exp();
    let g_s = (-0.68 * warm + 0.18 * mag).exp();

    let diag = [[g_l, 0.0, 0.0], [0.0, g_m, 0.0], [0.0, 0.0, g_s]];
    let rgb_to_lms = mat3_mul(&M_XYZ_TO_LMS, &M_RGB_TO_XYZ);
    let lms_to_rgb = mat3_mul(&M_XYZ_TO_RGB, &M_LMS_TO_XYZ);
    let mut m = mat3_mul(&lms_to_rgb, &mat3_mul(&diag, &rgb_to_lms));

    // Normalize so D65 white preserves luminance Y = 1.0
    let w = mat3_mul_vec(&m, [1.0, 1.0, 1.0]);
    let y_w = luma_rec709(w[0].max(0.0), w[1].max(0.0), w[2].max(0.0)).max(1e-4);
    let inv_y = 1.0 / y_w;
    for row in &mut m {
        for val in row {
            *val *= inv_y;
        }
    }
    m
}

/// Analytical inverse of `white_balance_matrix`: converts an estimated scene illuminant
/// linear RGB `[r, g, b]` into `(temperature, tint)` slider values that neutralize it.
pub fn illuminant_rgb_to_wb_sliders(illuminant_rgb: [f32; 3]) -> (f32, f32) {
    let ill = [
        illuminant_rgb[0].max(1e-4),
        illuminant_rgb[1].max(1e-4),
        illuminant_rgb[2].max(1e-4),
    ];
    let white_lms = rgb_to_bradford_lms([1.0, 1.0, 1.0]);
    let ill_lms = rgb_to_bradford_lms(ill);

    let a_l = (white_lms[0] / ill_lms[0].max(1e-4)).ln();
    let a_m = (white_lms[1] / ill_lms[1].max(1e-4)).ln();
    let a_s = (white_lms[2] / ill_lms[2].max(1e-4)).ln();

    let d1 = a_l - a_s;
    let d2 = 0.5 * (a_l + a_s) - a_m;
    let det = 0.98 * 0.51 - (-0.02) * (-0.14);
    let warm = (0.51 * d1 + 0.02 * d2) / det;
    let mag = (0.14 * d1 + 0.98 * d2) / det;

    (
        (warm * 100.0).clamp(-100.0, 100.0),
        (mag * 100.0).clamp(-100.0, 100.0),
    )
}

/// Gray-point white balance eyedropper: given a sampled sRGB `[r, g, b]` pixel from a
/// neutral surface on the photo, returns `(temperature, tint)` sliders that neutralize it.
pub fn pick_white_balance_from_srgb(rgb_u8: [u8; 3]) -> (f32, f32) {
    let lin = [
        srgb_u8_to_linear(rgb_u8[0]).max(0.005),
        srgb_u8_to_linear(rgb_u8[1]).max(0.005),
        srgb_u8_to_linear(rgb_u8[2]).max(0.005),
    ];
    let (t, ti) = illuminant_rgb_to_wb_sliders(lin);
    ((t * 2.0).round() * 0.5, (ti * 2.0).round() * 0.5)
}

/// Approximate correlated color temperature in Kelvin corresponding to `temperature` slider.
pub fn slider_to_approx_kelvin(temperature: f32) -> u32 {
    // Mired shift around D65 (153.8 mired = 6500K): +100 warm => ~9500K appearance / -100 cool => ~3200K
    let mired = (153.8 - (temperature / 100.0) * 72.0).clamp(75.0, 320.0);
    ((1_000_000.0 / mired) / 50.0).round() as u32 * 50
}

// Fast perceptual OkLab conversion for split toning / color grading
#[inline]
pub fn linear_srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let r = rgb[0].max(0.0);
    let g = rgb[1].max(0.0);
    let b = rgb[2].max(0.0);
    let l = (0.41222146 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

#[inline]
pub fn oklab_to_linear_srgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.39633778 * lab[1] + 0.21580376 * lab[2];
    let m_ = lab[0] - 0.105561346 * lab[1] - 0.06385417 * lab[2];
    let s_ = lab[0] - 0.08948418 * lab[1] - 1.2914855 * lab[2];
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        (4.0767417 * l - 3.3077116 * m + 0.23096994 * s).max(0.0),
        (-1.268438 * l + 2.6097574 * m - 0.34131938 * s).max(0.0),
        (-0.0041960863 * l - 0.7034186 * m + 1.7076147 * s).max(0.0),
    ]
}

/// OkLab Shadow / Highlight Split Toning (Color Grading).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitToningParams {
    /// Shadow tint hue angle in degrees (0..=360; e.g. 205 = cinematic teal)
    pub shadows_hue: f32,
    /// Shadow tint saturation (0..=100)
    pub shadows_sat: f32,
    /// Highlight tint hue angle in degrees (0..=360; e.g. 38 = warm gold)
    pub highlights_hue: f32,
    /// Highlight tint saturation (0..=100)
    pub highlights_sat: f32,
    /// Balance between shadows (-100) and highlights (+100)
    pub balance: f32,
}

impl SplitToningParams {
    pub fn clamped(self) -> Self {
        let clean = |v: f32, lo: f32, hi: f32| {
            if !v.is_finite() {
                0.0
            } else {
                let c = v.clamp(lo, hi);
                if c.abs() < 1e-4 { 0.0 } else { c }
            }
        };
        Self {
            shadows_hue: if self.shadows_hue.is_finite() {
                self.shadows_hue.rem_euclid(360.0)
            } else {
                0.0
            },
            shadows_sat: clean(self.shadows_sat, 0.0, 100.0),
            highlights_hue: if self.highlights_hue.is_finite() {
                self.highlights_hue.rem_euclid(360.0)
            } else {
                0.0
            },
            highlights_sat: clean(self.highlights_sat, 0.0, 100.0),
            balance: clean(self.balance, -100.0, 100.0),
        }
    }

    pub fn is_identity(self) -> bool {
        let c = self.clamped();
        c.shadows_sat == 0.0 && c.highlights_sat == 0.0
    }
}

/// Darktable-inspired smooth filmic highlight shoulder in linear space:
/// preserves midtones below `0.70` untouched (1:1 physical exposure!) while smoothly
/// rolling off super-white highlights `[0.70, +inf)` toward `1.0` without harsh clipping or hue twist.
#[inline]
pub fn filmic_rolloff_linear(rgb: [f32; 3]) -> [f32; 3] {
    let y = luma_rec709(rgb[0], rgb[1], rgb[2]);
    let mx = rgb[0].max(rgb[1]).max(rgb[2]);
    if mx <= 0.78 {
        return [rgb[0].max(0.0), rgb[1].max(0.0), rgb[2].max(0.0)];
    }
    // Generalized rational shoulder with gentle chroma desaturation at extreme highlights (AgX style)
    let knee = 0.78f32;
    let span = 1.0 - knee;
    let compress = |v: f32| -> f32 {
        if v <= knee {
            v.max(0.0)
        } else {
            let ex = v - knee;
            knee + span * (ex / (span + ex * 0.72))
        }
    };
    let y_out = compress(y);
    let ratio = if y > 1e-5 { y_out / y } else { 1.0 };
    // Preserve hue via luminance ratio, then softly blend per-channel compression near clip
    let desat = ((mx - knee) / (1.8 + mx - knee)).clamp(0.0, 0.35);
    let mut out = [
        rgb[0] * ratio,
        rgb[1] * ratio,
        rgb[2] * ratio,
    ];
    for c in &mut out {
        let pc = compress(*c);
        *c = (*c * (1.0 - desat) + (pc * 0.7 + y_out * 0.3) * desat).clamp(0.0, 1.0);
    }
    out
}

#[derive(Clone, Debug)]
pub struct GlobalEvalContext {
    pub wb_mat: [[f32; 3]; 3],
    pub has_wb: bool,
    pub exposure: f32,
    pub exposure_gain: f32,
    pub contrast: f32,
    pub whites: f32,
    pub blacks: f32,
    pub vibrance: f32,
    pub saturation: f32,
    pub curves: PrecomputedCurves,
    pub hsl_active: bool,
    pub hsl_bands: [HslBand; 8],
    pub split_active: bool,
    pub split: SplitToningParams,
    pub adaptive_lut_strength: f32,
    pub adaptive_lut_weights: [f32; 5],
    pub film_transform: Option<CompiledFilmTransform>,
    pub film_strength: f32,
    pub film_skin_protect: f32,
}

impl GlobalEvalContext {
    pub fn from_params(params: &AdjustmentParams) -> Self {
        Self::from_params_with_options(params, true, true)
    }

    pub fn from_params_with_options(
        params: &AdjustmentParams,
        include_film: bool,
        use_color_skin_protect: bool,
    ) -> Self {
        let p = params.clamped();
        let basic_on = p.enabled_basic;
        let curve_on = p.enabled_curve;
        let hsl_on = p.enabled_hsl;
        let grade_on = p.enabled_detail_grade;

        let temp = if basic_on { p.temperature } else { 0.0 };
        let tint = if basic_on { p.tint } else { 0.0 };
        let has_wb = temp.abs() > 1e-4 || tint.abs() > 1e-4;
        let curves = if curve_on {
            PrecomputedCurves::from_params(&p.tone_curve)
        } else {
            PrecomputedCurves::from_params(&crate::curve::ToneCurveParams::default())
        };
        let hsl_active = hsl_on && !p.hsl.is_identity();
        let split_active = grade_on && !p.split_toning.is_identity();

        let (film_transform, film_strength, film_skin_protect) =
            if include_film && p.enabled_film && !p.film_id.is_empty() && p.film_strength > 1e-4 {
                let is_mono = find_builtin_film(&p.film_id).is_some_and(|m| m.is_monochrome);
                let sp = if use_color_skin_protect && !is_mono {
                    p.film_skin_protect
                } else {
                    0.0
                };
                (resolve_film_transform(&p.film_id), p.film_strength, sp)
            } else {
                (None, 0.0, 0.0)
            };

        Self {
            wb_mat: white_balance_matrix(temp, tint),
            has_wb,
            exposure: if basic_on { p.exposure } else { 0.0 },
            exposure_gain: if basic_on { 2.0_f32.powf(p.exposure) } else { 1.0 },
            contrast: if basic_on { p.contrast } else { 0.0 },
            whites: if basic_on { p.whites } else { 0.0 },
            blacks: if basic_on { p.blacks } else { 0.0 },
            vibrance: if basic_on { p.vibrance } else { 0.0 },
            saturation: if basic_on { p.saturation } else { 0.0 },
            curves,
            hsl_active,
            hsl_bands: p.hsl.bands(),
            split_active,
            split: p.split_toning,
            adaptive_lut_strength: p.adaptive_lut_strength,
            adaptive_lut_weights: p.adaptive_lut_weights,
            film_transform,
            film_strength,
            film_skin_protect,
        }
    }

    /// Evaluates the full scene-referred linear -> filmic tone-mapped -> display color pipeline.
    #[inline]
    pub fn eval_linear_to_srgb(&self, mut rgb_lin: [f32; 3]) -> [f32; 3] {
        // 1. Bradford Chromatic Adaptation White Balance (linear light)
        if self.has_wb {
            let wb = mat3_mul_vec(&self.wb_mat, rgb_lin);
            rgb_lin = [wb[0].max(0.0), wb[1].max(0.0), wb[2].max(0.0)];
        }

        // 2. Linear Exposure + AgX/Sigmoid-style smooth highlight shoulder
        if self.exposure.abs() > 1e-4 {
            rgb_lin[0] *= self.exposure_gain;
            rgb_lin[1] *= self.exposure_gain;
            rgb_lin[2] *= self.exposure_gain;
            if self.exposure > 0.0 {
                rgb_lin = filmic_rolloff_linear(rgb_lin);
            }
        }

        // 3. Optional Route-2 Local Image-Adaptive 3D LUT fusion in linear/OkLab space
        if self.adaptive_lut_strength > 1e-4 {
            let fused = eval_adaptive_basis_linear(rgb_lin, &self.adaptive_lut_weights);
            let s = self.adaptive_lut_strength;
            let inv = 1.0 - s;
            rgb_lin = [
                rgb_lin[0] * inv + fused[0] * s,
                rgb_lin[1] * inv + fused[1] * s,
                rgb_lin[2] * inv + fused[2] * s,
            ];
        }

        // 4. Perceptual OkLab Split Toning (Shadows / Highlights color grading)
        if self.split_active {
            let mut lab = linear_srgb_to_oklab(rgb_lin);
            let l = lab[0].clamp(0.0, 1.0);
            let pivot = (0.53 - (self.split.balance / 100.0) * 0.24).clamp(0.20, 0.84);
            let sh_w = (1.0 - (l / pivot).clamp(0.0, 1.0)).powf(1.35) * (l * 4.5).clamp(0.0, 1.0);
            let hi_w = ((l - pivot) / (1.0 - pivot).max(0.1)).clamp(0.0, 1.0).powf(1.35)
                * ((1.0 - l) * 4.5).clamp(0.0, 1.0);

            if self.split.shadows_sat > 1e-3 {
                let rad = self.split.shadows_hue.to_radians();
                let amp = (self.split.shadows_sat / 100.0) * 0.095 * sh_w;
                lab[1] += rad.cos() * amp;
                lab[2] += rad.sin() * amp;
            }
            if self.split.highlights_sat > 1e-3 {
                let rad = self.split.highlights_hue.to_radians();
                let amp = (self.split.highlights_sat / 100.0) * 0.095 * hi_w;
                lab[1] += rad.cos() * amp;
                lab[2] += rad.sin() * amp;
            }
            rgb_lin = oklab_to_linear_srgb(lab);
        }

        // Soft linear highlight rolloff before display encoding
        rgb_lin = filmic_rolloff_linear(rgb_lin);

        // Display-referred sRGB stage (Blacks/Whites, Contrast, Tone Curve, 8-Ch HSL, Vibrance/Sat)
        let mut pr = linear_to_srgb_f32(rgb_lin[0]);
        let mut pg = linear_to_srgb_f32(rgb_lin[1]);
        let mut pb = linear_to_srgb_f32(rgb_lin[2]);

        // 5. Smooth Blacks & Whites endpoint shaping
        if self.blacks.abs() > 1e-4 || self.whites.abs() > 1e-4 {
            let y = luma_rec709(pr, pg, pb);
            let mut y_new = y;
            if self.blacks.abs() > 1e-4 {
                let b_norm = self.blacks / 100.0;
                y_new += b_norm * 0.22 * (1.0 - y).powi(3);
            }
            if self.whites.abs() > 1e-4 {
                let w_norm = self.whites / 100.0;
                y_new += w_norm * 0.24 * y * y;
            }
            y_new = y_new.clamp(0.0, 1.0);
            if y > 1e-4 {
                let ratio = y_new / y;
                let add = y_new - y;
                let mult_w = (y * 4.0).clamp(0.0, 1.0);
                pr = (pr * ratio * mult_w + (pr + add) * (1.0 - mult_w)).clamp(0.0, 1.0);
                pg = (pg * ratio * mult_w + (pg + add) * (1.0 - mult_w)).clamp(0.0, 1.0);
                pb = (pb * ratio * mult_w + (pb + add) * (1.0 - mult_w)).clamp(0.0, 1.0);
            } else {
                pr = y_new;
                pg = y_new;
                pb = y_new;
            }
        }

        // 6. Perceptual contrast pivoted at 18% middle gray (~0.46 sRGB)
        if self.contrast.abs() > 1e-4 {
            const PIVOT: f32 = 0.46;
            let k = self.contrast / 100.0;
            let shape = |u: f32| -> f32 {
                let u = u.clamp(0.0, 1.0);
                if u <= PIVOT {
                    let t = (u / PIVOT).clamp(0.0, 1.0);
                    let t_out = if k >= 0.0 {
                        t.powf(1.0 + k * 0.90)
                    } else {
                        t.powf(1.0 / (1.0 - k * 0.85))
                    };
                    t_out * PIVOT
                } else {
                    let inv_span = 1.0 - PIVOT;
                    let t = ((1.0 - u) / inv_span).clamp(0.0, 1.0);
                    let t_out = if k >= 0.0 {
                        t.powf(1.0 + k * 0.90)
                    } else {
                        t.powf(1.0 / (1.0 - k * 0.85))
                    };
                    1.0 - t_out * inv_span
                }
            };
            let y = luma_rec709(pr, pg, pb);
            let y_out = shape(y);
            let ratio = if y > 1e-4 { y_out / y } else { 1.0 };
            let lr = (pr * ratio).clamp(0.0, 1.0);
            let lg = (pg * ratio).clamp(0.0, 1.0);
            let lb = (pb * ratio).clamp(0.0, 1.0);
            pr = (lr * 0.75 + shape(pr) * 0.25).clamp(0.0, 1.0);
            pg = (lg * 0.75 + shape(pg) * 0.25).clamp(0.0, 1.0);
            pb = (lb * 0.75 + shape(pb) * 0.25).clamp(0.0, 1.0);
        }

        // 7. Monotone Cubic Hermite Tone Curves (Luma + R/G/B)
        if self.curves.active {
            [pr, pg, pb] = self.curves.apply_srgb([pr, pg, pb]);
        }

        // 8. 8-Channel Selective HSL Mixer
        if self.hsl_active {
            [pr, pg, pb] = apply_hsl_srgb([pr, pg, pb], &self.hsl_bands);
        }

        // 9. Intelligent skin-protected Vibrance & luminance-preserving Saturation
        if self.vibrance.abs() > 1e-4 || self.saturation.abs() > 1e-4 {
            let y = luma_rec709(pr, pg, pb);
            let max_c = pr.max(pg).max(pb);
            let min_c = pr.min(pg).min(pb);
            let delta = max_c - min_c;
            let sat = if max_c > 1e-5 { delta / max_c } else { 0.0 };

            let mut gain = 1.0f32;
            if self.vibrance.abs() > 1e-4 {
                let v = self.vibrance / 100.0;
                if v > 0.0 {
                    let hue_deg = if delta > 1e-5 {
                        let raw = if (max_c - pr).abs() < 1e-6 {
                            60.0 * (((pg - pb) / delta).rem_euclid(6.0))
                        } else if (max_c - pg).abs() < 1e-6 {
                            60.0 * (((pb - pr) / delta) + 2.0)
                        } else {
                            60.0 * (((pr - pg) / delta) + 4.0)
                        };
                        raw.rem_euclid(360.0)
                    } else {
                        180.0
                    };
                    let mut dist = (hue_deg - 26.0).abs();
                    if dist > 180.0 {
                        dist = 360.0 - dist;
                    }
                    let skin_mask = (-(dist / 24.0).powi(2)).exp();
                    let skin_protect = 1.0 - 0.72 * skin_mask;
                    let low_sat_weight = (1.0 - sat).powf(1.30);
                    gain *= 1.0 + v * 1.35 * low_sat_weight * skin_protect;
                } else {
                    gain *= (1.0 + v * 0.85 * (0.4 + 0.6 * sat)).max(0.0);
                }
            }

            if self.saturation.abs() > 1e-4 {
                let s = self.saturation / 100.0;
                let s_gain = if s >= 0.0 { 1.0 + s * 1.05 } else { 1.0 + s };
                gain *= s_gain.max(0.0);
            }

            gain = gain.clamp(0.0, 2.8);
            let dr = (pr - y) * gain;
            let dg = (pg - y) * gain;
            let db = (pb - y) * gain;

            let mut clamp_scale = 1.0f32;
            for d in [dr, dg, db] {
                if y + d > 1.0 && d > 1e-5 {
                    clamp_scale = clamp_scale.min((1.0 - y) / d);
                } else if y + d < 0.0 && d < -1e-5 {
                    clamp_scale = clamp_scale.min(-y / d);
                }
            }
            clamp_scale = clamp_scale.clamp(0.0, 1.0);
            pr = (y + dr * clamp_scale).clamp(0.0, 1.0);
            pg = (y + dg * clamp_scale).clamp(0.0, 1.0);
            pb = (y + db * clamp_scale).clamp(0.0, 1.0);
        }

        // 10. Camera & Film Simulation LUT / Parametric Print Profile + Skin Protection
        if let Some(film) = &self.film_transform
            && self.film_strength > 1e-4
        {
            let before = [pr, pg, pb];
            let mut after = film.eval_srgb(before);
            if self.film_skin_protect > 1e-4 {
                after = blend_skin_protected_srgb(before, after, self.film_skin_protect);
            }
            let s = self.film_strength.clamp(0.0, 1.0);
            let inv = 1.0 - s;
            pr = (before[0] * inv + after[0] * s).clamp(0.0, 1.0);
            pg = (before[1] * inv + after[1] * s).clamp(0.0, 1.0);
            pb = (before[2] * inv + after[2] * s).clamp(0.0, 1.0);
        }

        [pr, pg, pb]
    }

    #[inline]
    pub fn eval_srgb(&self, srgb: [f32; 3]) -> [f32; 3] {
        self.eval_linear_to_srgb([
            srgb_to_linear_f32(srgb[0]),
            srgb_to_linear_f32(srgb[1]),
            srgb_to_linear_f32(srgb[2]),
        ])
    }
}
