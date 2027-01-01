//! Luminance-dependent 3-octave organic silver-halide film grain (adapted from MIT
//! `proofgauge/halation/grain.py`):
//! - Deterministic per-photo hashing (zero slider-drag flicker!)
//! - Fine (1x), mid (2x), and coarse (5x) bilinearly interpolated smooth octaves
//! - Shadow/midtone weighted visibility envelope (`0.32*(1-y)^0.55 + 0.68*4y(1-y)`)
//! - Optional color negative dye-cloud coupling (`chroma_grain`, slightly richer blue grain)

use rayon::prelude::*;

use crate::color::luma_rec709;
use crate::{AdjustError, CancelToken};

#[derive(Clone, Copy, Debug)]
pub struct GrainProfile {
    /// Relative grain particle scale (`0.75` ultra-fine Ektar/Acros .. `1.35` chunky Tri-X/Hi-BW)
    pub size: f32,
    /// Color dye-cloud independence (`0.0` monochrome silver halide .. `0.45` high-ISO color neg)
    pub chroma: f32,
    /// Monochrome stocks get slightly crisper silver halide contrast
    pub monochrome: bool,
}

impl Default for GrainProfile {
    fn default() -> Self {
        Self {
            size: 1.0,
            chroma: 0.30,
            monochrome: false,
        }
    }
}

/// Fast deterministic splitmix64 -> approximate Gaussian [-2.5, +2.5] (sum of 3 uniform hashes,
/// zero trig, zero allocation, deterministic across thread scheduling!).
#[inline]
fn hash_gauss(x: u32, y: u32, seed: u64) -> f32 {
    let mut z = seed
        ^ ((x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        ^ ((y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // Extract 3 independent 16-bit uniforms -> Irwin-Hall approx N(0, 1)
    let u1 = (z & 0xFFFF) as f32 * (1.0 / 65535.0);
    let u2 = ((z >> 16) & 0xFFFF) as f32 * (1.0 / 65535.0);
    let u3 = ((z >> 32) & 0xFFFF) as f32 * (1.0 / 65535.0);
    // Variance of (u1+u2+u3 - 1.5) is 3/12 = 0.25 => std = 0.5 => multiply by 2.0 for unit std!
    (u1 + u2 + u3 - 1.5) * 2.0
}

/// Smooth bilinear value-noise octave at arbitrary fractional scale `period >= 1.0`.
#[inline]
fn sample_smooth_octave(fx: f32, fy: f32, seed: u64) -> f32 {
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    // Smoothstep hermite avoids sharp grid-axis seams
    let sx = tx * tx * (3.0 - 2.0 * tx);
    let sy = ty * ty * (3.0 - 2.0 * ty);

    let ux0 = x0 as u32;
    let uy0 = y0 as u32;
    let ux1 = (x0 + 1) as u32;
    let uy1 = (y0 + 1) as u32;

    let n00 = hash_gauss(ux0, uy0, seed);
    let n10 = hash_gauss(ux1, uy0, seed);
    let n01 = hash_gauss(ux0, uy1, seed);
    let n11 = hash_gauss(ux1, uy1, seed);

    let top = n00 + (n10 - n00) * sx;
    let bot = n01 + (n11 - n01) * sx;
    // Compensate bilinear attenuation (~0.68) so octave stays near unit variance
    (top + (bot - top) * sy) * 1.45
}

/// Organic silver halide visibility envelope: strongest in shadows & midtones, refined in highlights.
#[inline]
fn grain_visibility(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    let mid = 4.0 * y * (1.0 - y);
    let shadow = (1.0 - y).powf(0.55);
    0.32 * shadow + 0.68 * mid
}

/// Applies deterministic 3-octave organic film grain directly to display BGRA8 pixels in parallel.
///
/// - `grain_slider`: `0.0..=100.0`
/// - `size_scale`: user multiplier `0.5..=2.0`
/// - `seed`: deterministic per-photo hash so dragging sliders never causes grain flicker
#[allow(clippy::too_many_arguments)]
pub fn apply_film_grain_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    grain_slider: f32,
    size_scale: f32,
    profile: GrainProfile,
    seed: u64,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let amount = (grain_slider / 100.0).clamp(0.0, 1.0);
    if amount < 1e-4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let w = width as usize;
    let h = height as usize;
    if pixels.len() != w * h * 4 {
        return Err(AdjustError::InvalidFrame("颗粒缓冲区尺寸不匹配"));
    }

    // Resolution-invariant physical film grain scale (consistent between 1280px preview & 45MP export!)
    let res_scale = (w.min(h) as f32 / 960.0).max(0.45);
    let eff_size = (profile.size * size_scale.clamp(0.5, 2.0) * res_scale).max(0.5);
    let inv_fine = 1.0 / (0.85 * eff_size).max(0.75);
    let inv_mid = 1.0 / (2.05 * eff_size).max(1.4);
    let inv_coarse = 1.0 / (4.8 * eff_size).max(2.8);

    let strength = amount * if profile.monochrome { 0.115 } else { 0.078 };
    let chroma = if profile.monochrome {
        0.0
    } else {
        profile.chroma.clamp(0.0, 0.65)
    };
    let s0 = seed.wrapping_add(0x2383_A1B2_C3D4);
    let s1 = seed.wrapping_add(0x5007_E5F6_1122);
    let s2 = seed.wrapping_add(0x8007_99AA_BBCC);
    let sr = seed.wrapping_add(0x1010_2020_3030);
    let sg = seed.wrapping_add(0x4040_5050_6060);
    let sb = seed.wrapping_add(0x7070_8080_9090);

    pixels
        .par_chunks_mut(w * 4)
        .enumerate()
        .try_for_each(|(y, row)| {
            if y % 64 == 0 && cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(AdjustError::Cancelled);
            }
            let yf = y as f32;
            let fy_f = yf * inv_fine;
            let fy_m = yf * inv_mid;
            let fy_c = yf * inv_coarse;

            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let xf = x as f32;
                let r = px[2] as f32 * (1.0 / 255.0);
                let g = px[1] as f32 * (1.0 / 255.0);
                let b = px[0] as f32 * (1.0 / 255.0);
                let vis = grain_visibility(luma_rec709(r, g, b));

                let fine = sample_smooth_octave(xf * inv_fine, fy_f, s0);
                let mid = sample_smooth_octave(xf * inv_mid, fy_m, s1);
                let coarse = sample_smooth_octave(xf * inv_coarse, fy_c, s2);
                // 3-octave organic grain mixture normalized near unit std
                let mono = (0.48 * fine + 0.34 * mid + 0.18 * coarse) * 1.15;

                if chroma <= 1e-4 {
                    let delta = strength * vis * mono;
                    let mod_v = 1.0 + delta;
                    let sparkle = 0.32 * delta;
                    px[2] = ((r * mod_v + sparkle) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    px[1] = ((g * mod_v + sparkle) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    px[0] = ((b * mod_v + sparkle) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                } else {
                    let fx_f = xf * inv_fine;
                    let gr = ((1.0 - chroma) * mono + chroma * sample_smooth_octave(fx_f, fy_f, sr)) * 0.94;
                    let gg = (1.0 - chroma) * mono + chroma * sample_smooth_octave(fx_f, fy_f, sg);
                    let gb = ((1.0 - chroma) * mono + chroma * sample_smooth_octave(fx_f, fy_f, sb)) * 1.14;

                    let dr = strength * vis * gr;
                    let dg = strength * vis * gg;
                    let db = strength * vis * gb;
                    px[2] = ((r * (1.0 + dr) + 0.26 * dr) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    px[1] = ((g * (1.0 + dg) + 0.26 * dg) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    px[0] = ((b * (1.0 + db) + 0.26 * db) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
            Ok(())
        })
}
