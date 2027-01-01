//! 8-Channel Selective HSL Mixer (Red, Orange, Yellow, Green, Aqua, Blue, Purple, Magenta).
//! Absorbed from RapidRAW's non-uniform Gaussian hue bands with low-saturation gray-axis
//! protection and luminance conservation, baked cleanly into the 33³ 3D LUT.

use serde::{Deserialize, Serialize};

use crate::color::luma_rec709;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HslChannel {
    Red = 0,
    Orange = 1,
    Yellow = 2,
    Green = 3,
    Aqua = 4,
    Blue = 5,
    Purple = 6,
    Magenta = 7,
}

pub const ALL_HSL_CHANNELS: [HslChannel; 8] = [
    HslChannel::Red,
    HslChannel::Orange,
    HslChannel::Yellow,
    HslChannel::Green,
    HslChannel::Aqua,
    HslChannel::Blue,
    HslChannel::Purple,
    HslChannel::Magenta,
];

impl HslChannel {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Red => "红",
            Self::Orange => "橙",
            Self::Yellow => "黄",
            Self::Green => "绿",
            Self::Aqua => "青",
            Self::Blue => "蓝",
            Self::Purple => "紫",
            Self::Magenta => "品红",
        }
    }

    pub const fn swatch_hex(self) -> u32 {
        match self {
            Self::Red => 0xE5484D,
            Self::Orange => 0xF76B15,
            Self::Yellow => 0xE5B817,
            Self::Green => 0x30A46C,
            Self::Aqua => 0x12A594,
            Self::Blue => 0x3B82F6,
            Self::Purple => 0x8E4EC6,
            Self::Magenta => 0xD6409F,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HslBand {
    /// Hue shift (-100 ..= +100 -> approx -30° .. +30°)
    pub hue: f32,
    /// Saturation shift (-100 ..= +100)
    pub saturation: f32,
    /// Luminance shift (-100 ..= +100)
    pub luminance: f32,
}

impl HslBand {
    pub fn clamped(self) -> Self {
        let clean = |v: f32| {
            if !v.is_finite() {
                0.0
            } else {
                let c = v.clamp(-100.0, 100.0);
                if c.abs() < 1e-4 { 0.0 } else { c }
            }
        };
        Self {
            hue: clean(self.hue),
            saturation: clean(self.saturation),
            luminance: clean(self.luminance),
        }
    }

    pub fn is_identity(self) -> bool {
        let c = self.clamped();
        c.hue == 0.0 && c.saturation == 0.0 && c.luminance == 0.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HslParams {
    pub red: HslBand,
    pub orange: HslBand,
    pub yellow: HslBand,
    pub green: HslBand,
    pub aqua: HslBand,
    pub blue: HslBand,
    pub purple: HslBand,
    pub magenta: HslBand,
}

impl HslParams {
    pub fn clamped(&self) -> Self {
        Self {
            red: self.red.clamped(),
            orange: self.orange.clamped(),
            yellow: self.yellow.clamped(),
            green: self.green.clamped(),
            aqua: self.aqua.clamped(),
            blue: self.blue.clamped(),
            purple: self.purple.clamped(),
            magenta: self.magenta.clamped(),
        }
    }

    pub fn is_identity(&self) -> bool {
        self.bands().iter().all(|b| b.is_identity())
    }

    pub fn bands(&self) -> [HslBand; 8] {
        [
            self.red,
            self.orange,
            self.yellow,
            self.green,
            self.aqua,
            self.blue,
            self.purple,
            self.magenta,
        ]
    }

    pub fn band(&self, ch: HslChannel) -> HslBand {
        match ch {
            HslChannel::Red => self.red,
            HslChannel::Orange => self.orange,
            HslChannel::Yellow => self.yellow,
            HslChannel::Green => self.green,
            HslChannel::Aqua => self.aqua,
            HslChannel::Blue => self.blue,
            HslChannel::Purple => self.purple,
            HslChannel::Magenta => self.magenta,
        }
    }

    pub fn band_mut(&mut self, ch: HslChannel) -> &mut HslBand {
        match ch {
            HslChannel::Red => &mut self.red,
            HslChannel::Orange => &mut self.orange,
            HslChannel::Yellow => &mut self.yellow,
            HslChannel::Green => &mut self.green,
            HslChannel::Aqua => &mut self.aqua,
            HslChannel::Blue => &mut self.blue,
            HslChannel::Purple => &mut self.purple,
            HslChannel::Magenta => &mut self.magenta,
        }
    }
}

// Photographic non-uniform hue centers (degrees) and Gaussian bandwidths (sigma in degrees).
// Narrower orange band isolates portrait skin tones cleanly without bleeding into yellow/red.
const BAND_CENTERS_DEG: [f32; 8] = [0.0, 28.0, 56.0, 120.0, 178.0, 224.0, 274.0, 322.0];
const BAND_SIGMA_DEG: [f32; 8] = [22.0, 18.0, 22.0, 34.0, 24.0, 28.0, 26.0, 24.0];

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn rgb_to_hsl(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = rgb[0];
    let g = rgb[1];
    let b = rgb[2];
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let l = 0.5 * (mx + mn);
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
    let h = if (mx - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (mx - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

#[inline]
fn hsl_to_rgb(h_deg: f32, s: f32, l: f32) -> [f32; 3] {
    if s < 1e-6 {
        return [l, l, l];
    }
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h_deg.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - 0.5 * c;
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}

/// Evaluates 8-channel selective HSL in perceptual sRGB `[0, 1]` with gray-axis protection.
#[inline]
pub fn apply_hsl_srgb(rgb: [f32; 3], bands: &[HslBand; 8]) -> [f32; 3] {
    let (h, s, l) = rgb_to_hsl(rgb);
    // Low-saturation gray-axis protection prevents neutral shadows/whites from tinting
    let chroma_gate = smoothstep(0.04, 0.18, s) * smoothstep(0.02, 0.10, l) * smoothstep(0.02, 0.10, 1.0 - l);
    if chroma_gate < 1e-5 {
        return rgb;
    }

    let mut w_sum = 0.0f32;
    let mut dh = 0.0f32;
    let mut ds = 0.0f32;
    let mut dl = 0.0f32;
    for i in 0..8 {
        let mut dist = (h - BAND_CENTERS_DEG[i]).abs();
        if dist > 180.0 {
            dist = 360.0 - dist;
        }
        let w = (-0.5 * (dist / BAND_SIGMA_DEG[i]).powi(2)).exp();
        if w > 1e-4 {
            w_sum += w;
            dh += w * bands[i].hue;
            ds += w * bands[i].saturation;
            dl += w * bands[i].luminance;
        }
    }
    if w_sum < 1e-5 {
        return rgb;
    }
    let inv = 1.0 / w_sum;
    let h_shift = (dh * inv / 100.0) * 32.0 * chroma_gate;
    let s_shift = (ds * inv / 100.0) * chroma_gate;
    let l_shift = (dl * inv / 100.0) * 0.28 * chroma_gate;

    if h_shift.abs() < 1e-4 && s_shift.abs() < 1e-4 && l_shift.abs() < 1e-4 {
        return rgb;
    }

    let orig_y = luma_rec709(rgb[0], rgb[1], rgb[2]);
    let new_h = (h + h_shift).rem_euclid(360.0);
    let new_s = if s_shift >= 0.0 {
        (s + (1.0 - s) * s_shift * 0.85).clamp(0.0, 1.0)
    } else {
        (s * (1.0 + s_shift)).clamp(0.0, 1.0)
    };
    let mut out = hsl_to_rgb(new_h, new_s, l);

    // Conserve perceptual Rec.709 luminance across hue shifts, then apply explicit luminance delta
    let cur_y = luma_rec709(out[0], out[1], out[2]);
    let target_y = (orig_y + l_shift * (0.35 + 0.65 * (1.0 - (2.0 * orig_y - 1.0).abs()))).clamp(0.0, 1.0);
    if cur_y > 1e-4 {
        let ratio = (target_y / cur_y).clamp(0.25, 3.0);
        out[0] = (out[0] * ratio).clamp(0.0, 1.0);
        out[1] = (out[1] * ratio).clamp(0.0, 1.0);
        out[2] = (out[2] * ratio).clamp(0.0, 1.0);
    }
    out
}
