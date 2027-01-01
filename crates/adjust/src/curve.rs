//! Fritsch-Carlson monotone cubic Hermite tone curves (Luma + R / G / B).
//! Zero overshoot / ringing, pre-sampled to 256-entry LUTs and baked directly
//! into the 33³ 3D LUT so interactive curve dragging has zero extra pixel cost.

use serde::{Deserialize, Serialize};

pub const MAX_CURVE_POINTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CurveChannel {
    Luma,
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub x: f32,
    pub y: f32,
}

impl CurvePoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

fn default_identity_points() -> Vec<CurvePoint> {
    vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(1.0, 1.0)]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToneCurveParams {
    pub luma: Vec<CurvePoint>,
    pub red: Vec<CurvePoint>,
    pub green: Vec<CurvePoint>,
    pub blue: Vec<CurvePoint>,
}

impl Default for ToneCurveParams {
    fn default() -> Self {
        Self {
            luma: default_identity_points(),
            red: default_identity_points(),
            green: default_identity_points(),
            blue: default_identity_points(),
        }
    }
}

pub fn sanitize_curve_points(points: &[CurvePoint]) -> Vec<CurvePoint> {
    let mut clean: Vec<CurvePoint> = points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .map(|p| CurvePoint::new(p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0)))
        .collect();
    clean.sort_by(|a, b| a.x.total_cmp(&b.x));

    // Deduplicate points that are too close in X (prevents vertical tangent spikes)
    let mut dedup: Vec<CurvePoint> = Vec::with_capacity(clean.len().min(MAX_CURVE_POINTS));
    for pt in clean {
        if let Some(last) = dedup.last_mut()
            && (pt.x - last.x).abs() < 0.015
        {
            *last = pt;
            continue;
        }
        if dedup.len() < MAX_CURVE_POINTS {
            dedup.push(pt);
        }
    }
    if dedup.len() < 2 {
        return default_identity_points();
    }
    dedup
}

fn is_channel_identity(points: &[CurvePoint]) -> bool {
    let clean = sanitize_curve_points(points);
    clean.iter().all(|p| (p.x - p.y).abs() < 1e-3)
}

impl ToneCurveParams {
    pub fn clamped(&self) -> Self {
        Self {
            luma: sanitize_curve_points(&self.luma),
            red: sanitize_curve_points(&self.red),
            green: sanitize_curve_points(&self.green),
            blue: sanitize_curve_points(&self.blue),
        }
    }

    pub fn is_identity(&self) -> bool {
        is_channel_identity(&self.luma)
            && is_channel_identity(&self.red)
            && is_channel_identity(&self.green)
            && is_channel_identity(&self.blue)
    }

    pub fn channel(&self, ch: CurveChannel) -> &[CurvePoint] {
        match ch {
            CurveChannel::Luma => &self.luma,
            CurveChannel::Red => &self.red,
            CurveChannel::Green => &self.green,
            CurveChannel::Blue => &self.blue,
        }
    }

    pub fn channel_mut(&mut self, ch: CurveChannel) -> &mut Vec<CurvePoint> {
        match ch {
            CurveChannel::Luma => &mut self.luma,
            CurveChannel::Red => &mut self.red,
            CurveChannel::Green => &mut self.green,
            CurveChannel::Blue => &mut self.blue,
        }
    }

    /// Creates a subtle filmic S-curve (`strength` in `-1.0..=1.0`).
    pub fn filmic_s_curve(strength: f32) -> Self {
        let s = strength.clamp(-1.0, 1.0) * 0.065;
        Self {
            luma: vec![
                CurvePoint::new(0.0, 0.0),
                CurvePoint::new(0.25, (0.25 - s).clamp(0.0, 1.0)),
                CurvePoint::new(0.50, 0.50),
                CurvePoint::new(0.75, (0.75 + s).clamp(0.0, 1.0)),
                CurvePoint::new(1.0, 1.0),
            ],
            ..Default::default()
        }
    }
}

/// Evaluates a Fritsch-Carlson monotone cubic Hermite spline on sanitized control points.
pub fn sample_monotone_curve_lut(points: &[CurvePoint]) -> [f32; 256] {
    let pts = sanitize_curve_points(points);
    let n = pts.len();
    let mut dx = vec![0.0f32; n - 1];
    let mut secant = vec![0.0f32; n - 1];
    for i in 0..n - 1 {
        let h = (pts[i + 1].x - pts[i].x).max(1e-5);
        dx[i] = h;
        secant[i] = (pts[i + 1].y - pts[i].y) / h;
    }

    let mut m = vec![0.0f32; n];
    m[0] = secant[0];
    m[n - 1] = secant[n - 2];
    for i in 1..n - 1 {
        if secant[i - 1] * secant[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            m[i] = 0.5 * (secant[i - 1] + secant[i]);
        }
    }

    // Fritsch-Carlson monotonicity constraint (alpha^2 + beta^2 <= 9)
    for i in 0..n - 1 {
        let d = secant[i];
        if d.abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let alpha = m[i] / d;
            let beta = m[i + 1] / d;
            let sq = alpha * alpha + beta * beta;
            if sq > 9.0 {
                let tau = 3.0 / sq.sqrt();
                m[i] = tau * alpha * d;
                m[i + 1] = tau * beta * d;
            }
        }
    }

    let mut lut = [0.0f32; 256];
    let mut seg = 0usize;
    for (idx, slot) in lut.iter_mut().enumerate() {
        let x = idx as f32 / 255.0;
        if x <= pts[0].x {
            *slot = pts[0].y;
            continue;
        }
        if x >= pts[n - 1].x {
            *slot = pts[n - 1].y;
            continue;
        }
        while seg + 1 < n - 1 && x > pts[seg + 1].x {
            seg += 1;
        }
        let h = dx[seg];
        let t = ((x - pts[seg].x) / h).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        let y = h00 * pts[seg].y + h10 * h * m[seg] + h01 * pts[seg + 1].y + h11 * h * m[seg + 1];
        *slot = y.clamp(0.0, 1.0);
    }
    lut
}

#[derive(Clone, Debug)]
pub struct PrecomputedCurves {
    pub active: bool,
    pub luma: [f32; 256],
    pub red: [f32; 256],
    pub green: [f32; 256],
    pub blue: [f32; 256],
}

impl PrecomputedCurves {
    pub fn from_params(params: &ToneCurveParams) -> Self {
        let active = !params.is_identity();
        if !active {
            let id = std::array::from_fn(|i| i as f32 / 255.0);
            return Self {
                active: false,
                luma: id,
                red: id,
                green: id,
                blue: id,
            };
        }
        Self {
            active: true,
            luma: sample_monotone_curve_lut(&params.luma),
            red: sample_monotone_curve_lut(&params.red),
            green: sample_monotone_curve_lut(&params.green),
            blue: sample_monotone_curve_lut(&params.blue),
        }
    }

    #[inline]
    fn eval_lut(lut: &[f32; 256], x: f32) -> f32 {
        let scaled = x.clamp(0.0, 1.0) * 255.0;
        let i0 = (scaled.floor() as usize).min(255);
        let i1 = (i0 + 1).min(255);
        let t = scaled - i0 as f32;
        lut[i0] + (lut[i1] - lut[i0]) * t
    }

    #[inline]
    pub fn apply_srgb(&self, rgb: [f32; 3]) -> [f32; 3] {
        if !self.active {
            return rgb;
        }
        let r = Self::eval_lut(&self.red, Self::eval_lut(&self.luma, rgb[0]));
        let g = Self::eval_lut(&self.green, Self::eval_lut(&self.luma, rgb[1]));
        let b = Self::eval_lut(&self.blue, Self::eval_lut(&self.luma, rgb[2]));
        [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
    }
}
