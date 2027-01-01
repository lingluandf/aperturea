//! Curated 20-stock flagship multi-brand camera & film emulation catalog:
//! - 10 physical spectral-measurement `.cube` LUTs (CC BY-SA 4.0 / MIT, embedded as compact 21³ u16)
//! - 10 original calibrated linear/OkLab parametric camera & film simulations
//! - Full support for custom external `.cube` and RawTherapee HaldCLUT `.png` LUTs (`custom:<path>`)

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::color::{
    linear_srgb_to_oklab, linear_to_srgb_f32, luma_rec709, mat3_mul_vec, oklab_to_linear_srgb,
    srgb_to_linear_f32,
};
use crate::grain::GrainProfile;
use crate::halation::HalationProfile;
use crate::lut_io::{RgbCubeLut, load_external_lut_cached, load_packed_luts};

static EMBEDDED_LUTS_BYTES: &[u8] = include_bytes!("../assets/film_luts_21.bin");

fn embedded_luts() -> &'static HashMap<String, Arc<RgbCubeLut>> {
    static MAP: OnceLock<HashMap<String, Arc<RgbCubeLut>>> = OnceLock::new();
    MAP.get_or_init(|| load_packed_luts(EMBEDDED_LUTS_BYTES))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilmBrand {
    Kodak,
    Fujifilm,
    Leica,
    RicohPentax,
    Monochrome,
}

impl FilmBrand {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Kodak => "柯达",
            Self::Fujifilm => "富士",
            Self::Leica => "徕卡",
            Self::RicohPentax => "理光·宾得",
            Self::Monochrome => "经典黑白",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FilmStockMeta {
    pub id: &'static str,
    pub name_zh: &'static str,
    pub short_label: &'static str,
    pub brand: FilmBrand,
    pub is_monochrome: bool,
    pub tagline: &'static str,
    pub best_for: &'static str,
    pub default_strength: f32,
    pub default_grain: f32,
    pub default_grain_size: f32,
    pub default_halation: f32,
    pub default_bloom: f32,
    pub default_skin_protect: f32,
    /// Target EV shift when AI pre-normalizes an image for this stock's sweet spot.
    pub sweet_spot_ev: f32,
    /// Target WB warmth nudge (`-12..+12`) preserving the stock's signature mood.
    pub sweet_spot_temp: f32,
    pub halation: HalationProfile,
    pub grain: GrainProfile,
    /// Three representative RGB hex colors for UI badge accents.
    pub swatch_colors: [u32; 3],
}

pub const BUILTIN_FILM_STOCKS: &[FilmStockMeta] = &[
    // --- KODAK (7) ---
    FilmStockMeta {
        id: "kodak-2383",
        name_zh: "柯达 2383 电影印片",
        short_label: "2383",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "青橙电影感 · 深邃暗部与浓郁高光",
        best_for: "街拍 / 夜景 / 电影感叙事",
        default_strength: 0.90,
        default_grain: 24.0,
        default_grain_size: 1.0,
        default_halation: 36.0,
        default_bloom: 14.0,
        default_skin_protect: 0.55,
        sweet_spot_ev: -0.05,
        sweet_spot_temp: 2.0,
        halation: HalationProfile {
            threshold: 0.66,
            tint: [1.00, 0.24, 0.04],
            radius: 1.05,
        },
        grain: GrainProfile {
            size: 0.98,
            chroma: 0.30,
            monochrome: false,
        },
        swatch_colors: [0x1C3B47, 0xD17B3F, 0xF2D49B],
    },
    FilmStockMeta {
        id: "cinestill-800t",
        name_zh: "CineStill 800T 夜景霓虹",
        short_label: "800T",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "钨丝冷青底色 · 标志性红色高光红晕",
        best_for: "夜景霓虹 / 雨夜街道 / 港风氛围",
        default_strength: 0.92,
        default_grain: 34.0,
        default_grain_size: 1.12,
        default_halation: 68.0,
        default_bloom: 22.0,
        default_skin_protect: 0.45,
        sweet_spot_ev: -0.10,
        sweet_spot_temp: -10.0,
        halation: HalationProfile {
            threshold: 0.58,
            tint: [1.00, 0.16, 0.03],
            radius: 1.32,
        },
        grain: GrainProfile {
            size: 1.14,
            chroma: 0.40,
            monochrome: false,
        },
        swatch_colors: [0x102A3A, 0x39A2AE, 0xE8432E],
    },
    FilmStockMeta {
        id: "kodak-portra-400",
        name_zh: "柯达 Portra 400 人像",
        short_label: "P400",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "柔和通透肤色 · 超宽容度奶油高光",
        best_for: "人像 / 逆光 / 婚礼与生活记录",
        default_strength: 0.88,
        default_grain: 18.0,
        default_grain_size: 0.92,
        default_halation: 14.0,
        default_bloom: 12.0,
        default_skin_protect: 0.72,
        sweet_spot_ev: 0.18,
        sweet_spot_temp: 4.0,
        halation: HalationProfile {
            threshold: 0.74,
            tint: [1.00, 0.34, 0.10],
            radius: 0.90,
        },
        grain: GrainProfile {
            size: 0.88,
            chroma: 0.24,
            monochrome: false,
        },
        swatch_colors: [0x6E5B4B, 0xDCA882, 0xF5E3CF],
    },
    FilmStockMeta {
        id: "kodak-gold-200",
        name_zh: "柯达 Gold 200 暖阳",
        short_label: "G200",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "怀旧金黄日光 · 温暖通透日常感",
        best_for: "晴天 / 日落 / 旅行日常",
        default_strength: 0.88,
        default_grain: 24.0,
        default_grain_size: 0.98,
        default_halation: 18.0,
        default_bloom: 14.0,
        default_skin_protect: 0.58,
        sweet_spot_ev: 0.08,
        sweet_spot_temp: 6.0,
        halation: HalationProfile {
            threshold: 0.70,
            tint: [1.00, 0.32, 0.07],
            radius: 0.95,
        },
        grain: GrainProfile {
            size: 0.96,
            chroma: 0.30,
            monochrome: false,
        },
        swatch_colors: [0x59442E, 0xE2A53B, 0xF7DF9C],
    },
    FilmStockMeta {
        id: "kodak-ektar-100",
        name_zh: "柯达 Ektar 100 鲜艳",
        short_label: "EK100",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "极细颗粒 · 饱和红蓝与锐利反差",
        best_for: "蓝天风光 / 色彩建筑 / 静物",
        default_strength: 0.86,
        default_grain: 10.0,
        default_grain_size: 0.78,
        default_halation: 12.0,
        default_bloom: 6.0,
        default_skin_protect: 0.68,
        sweet_spot_ev: 0.0,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.76,
            tint: [1.00, 0.25, 0.05],
            radius: 0.82,
        },
        grain: GrainProfile {
            size: 0.76,
            chroma: 0.22,
            monochrome: false,
        },
        swatch_colors: [0x1D4E89, 0xD64045, 0xF4B942],
    },
    FilmStockMeta {
        id: "kodak-kodachrome-64",
        name_zh: "柯达 Kodachrome 64",
        short_label: "K64",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "传奇反转片 · 厚重红调与扎实的黑位",
        best_for: "纪实人文 / 复古胶片 / 黄金时刻",
        default_strength: 0.90,
        default_grain: 16.0,
        default_grain_size: 0.84,
        default_halation: 22.0,
        default_bloom: 8.0,
        default_skin_protect: 0.52,
        sweet_spot_ev: -0.05,
        sweet_spot_temp: 3.0,
        halation: HalationProfile {
            threshold: 0.68,
            tint: [1.00, 0.28, 0.06],
            radius: 0.96,
        },
        grain: GrainProfile {
            size: 0.82,
            chroma: 0.34,
            monochrome: false,
        },
        swatch_colors: [0x2C241E, 0xB83227, 0xE6B86E],
    },
    FilmStockMeta {
        id: "kodak-aerocolor-iv",
        name_zh: "柯达 Aerocolor IV 航拍",
        short_label: "AERO",
        brand: FilmBrand::Kodak,
        is_monochrome: false,
        tagline: "陶土暖红与通透青空 · 独特电影分卷味",
        best_for: "旅行风光 / 晴日人像 / 海岸",
        default_strength: 0.88,
        default_grain: 16.0,
        default_grain_size: 0.86,
        default_halation: 26.0,
        default_bloom: 10.0,
        default_skin_protect: 0.60,
        sweet_spot_ev: 0.08,
        sweet_spot_temp: 2.0,
        halation: HalationProfile {
            threshold: 0.68,
            tint: [1.00, 0.22, 0.04],
            radius: 1.05,
        },
        grain: GrainProfile {
            size: 0.84,
            chroma: 0.26,
            monochrome: false,
        },
        swatch_colors: [0x2A6F7D, 0xCC5A3D, 0xF0D2A2],
    },
    // --- FUJIFILM (6) ---
    FilmStockMeta {
        id: "fuji-classic-chrome",
        name_zh: "富士 Classic Chrome",
        short_label: "CC",
        brand: FilmBrand::Fujifilm,
        is_monochrome: false,
        tagline: "经典正片 · 低饱和青空与沉稳纪实感",
        best_for: "城市街拍 / 建筑纪实 / 阴天",
        default_strength: 0.92,
        default_grain: 16.0,
        default_grain_size: 0.90,
        default_halation: 8.0,
        default_bloom: 6.0,
        default_skin_protect: 0.55,
        sweet_spot_ev: -0.04,
        sweet_spot_temp: -2.0,
        halation: HalationProfile {
            threshold: 0.78,
            tint: [1.00, 0.36, 0.12],
            radius: 0.80,
        },
        grain: GrainProfile {
            size: 0.88,
            chroma: 0.18,
            monochrome: false,
        },
        swatch_colors: [0x2B3A42, 0x5B7B84, 0xC49F78],
    },
    FilmStockMeta {
        id: "fuji-classic-neg",
        name_zh: "富士 Classic Neg 经典负片",
        short_label: "NC",
        brand: FilmBrand::Fujifilm,
        is_monochrome: false,
        tagline: "暗部墨绿偏青 · 高光复古珊瑚暖调",
        best_for: "胶片感日常 / 街头人文 / 咖啡馆",
        default_strength: 0.92,
        default_grain: 22.0,
        default_grain_size: 0.98,
        default_halation: 16.0,
        default_bloom: 10.0,
        default_skin_protect: 0.58,
        sweet_spot_ev: 0.02,
        sweet_spot_temp: 1.0,
        halation: HalationProfile {
            threshold: 0.72,
            tint: [1.00, 0.30, 0.08],
            radius: 0.92,
        },
        grain: GrainProfile {
            size: 0.96,
            chroma: 0.28,
            monochrome: false,
        },
        swatch_colors: [0x1E3D36, 0xC95D4B, 0xE8C79B],
    },
    FilmStockMeta {
        id: "fuji-pro-400h",
        name_zh: "富士 Pro 400H 日系清透",
        short_label: "400H",
        brand: FilmBrand::Fujifilm,
        is_monochrome: false,
        tagline: "轻盈粉青调 · 日系空气感与透亮肤色",
        best_for: "日系人像 / 海边晴日 / 过曝清新",
        default_strength: 0.88,
        default_grain: 16.0,
        default_grain_size: 0.90,
        default_halation: 12.0,
        default_bloom: 16.0,
        default_skin_protect: 0.72,
        sweet_spot_ev: 0.24,
        sweet_spot_temp: -3.0,
        halation: HalationProfile {
            threshold: 0.76,
            tint: [1.00, 0.42, 0.20],
            radius: 0.86,
        },
        grain: GrainProfile {
            size: 0.88,
            chroma: 0.24,
            monochrome: false,
        },
        swatch_colors: [0x5A8B8C, 0xB8D8D8, 0xF4E2D8],
    },
    FilmStockMeta {
        id: "fuji-velvia-100",
        name_zh: "富士 Velvia 100 浓郁风光",
        short_label: "V100",
        brand: FilmBrand::Fujifilm,
        is_monochrome: false,
        tagline: "传奇风景反转片 · 苍翠森林与绚丽霞光",
        best_for: "山川湖海 / 日出晚霞 / 森林植被",
        default_strength: 0.85,
        default_grain: 8.0,
        default_grain_size: 0.76,
        default_halation: 10.0,
        default_bloom: 6.0,
        default_skin_protect: 0.72,
        sweet_spot_ev: -0.04,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.76,
            tint: [1.00, 0.28, 0.08],
            radius: 0.84,
        },
        grain: GrainProfile {
            size: 0.74,
            chroma: 0.20,
            monochrome: false,
        },
        swatch_colors: [0x145A32, 0x2471A3, 0xD35400],
    },
    FilmStockMeta {
        id: "fuji-eterna-500t",
        name_zh: "富士 Eterna 500T 电影柔调",
        short_label: "ET500",
        brand: FilmBrand::Fujifilm,
        is_monochrome: false,
        tagline: "柔和低反差电影卷 · 丝滑暗部青调过渡",
        best_for: "氛围感人像 / 阴雨天 / 室内静谧",
        default_strength: 0.90,
        default_grain: 20.0,
        default_grain_size: 0.96,
        default_halation: 24.0,
        default_bloom: 18.0,
        default_skin_protect: 0.62,
        sweet_spot_ev: 0.05,
        sweet_spot_temp: -3.0,
        halation: HalationProfile {
            threshold: 0.70,
            tint: [1.00, 0.34, 0.10],
            radius: 0.98,
        },
        grain: GrainProfile {
            size: 0.94,
            chroma: 0.26,
            monochrome: false,
        },
        swatch_colors: [0x263840, 0x67808A, 0xD8C5B0],
    },
    // --- LEICA (2) ---
    FilmStockMeta {
        id: "leica-m9-ccd",
        name_zh: "徕卡 M9 CCD 德味彩色",
        short_label: "M9",
        brand: FilmBrand::Leica,
        is_monochrome: false,
        tagline: "柯达 CCD 浓郁钴蓝与丝绒暗红 · 扎实微反差",
        best_for: "欧洲街拍 / 人文光影 / 金属与红蓝",
        default_strength: 0.92,
        default_grain: 0.0,
        default_grain_size: 0.80,
        default_halation: 0.0,
        default_bloom: 6.0,
        default_skin_protect: 0.62,
        sweet_spot_ev: -0.06,
        sweet_spot_temp: 2.0,
        halation: HalationProfile {
            threshold: 0.82,
            tint: [1.00, 0.32, 0.08],
            radius: 0.75,
        },
        grain: GrainProfile {
            size: 0.78,
            chroma: 0.12,
            monochrome: false,
        },
        swatch_colors: [0x142A4F, 0xA82026, 0xD4AF7A],
    },
    FilmStockMeta {
        id: "leica-monochrom",
        name_zh: "徕卡 M9 纪实黑白",
        short_label: "M9BW",
        brand: FilmBrand::Leica,
        is_monochrome: true,
        tagline: "油润黑阶与雕刻感灰阶 · 极净无噪黑白",
        best_for: "极简建筑 / 光影肖像 / 纪实人文",
        default_strength: 1.0,
        default_grain: 6.0,
        default_grain_size: 0.80,
        default_halation: 0.0,
        default_bloom: 8.0,
        default_skin_protect: 0.0,
        sweet_spot_ev: -0.05,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.76,
            tint: [1.00, 0.98, 0.94],
            radius: 0.80,
        },
        grain: GrainProfile {
            size: 0.78,
            chroma: 0.0,
            monochrome: true,
        },
        swatch_colors: [0x111111, 0x6E6E6E, 0xE6E4DF],
    },
    // --- RICOH / PENTAX (4) ---
    FilmStockMeta {
        id: "ricoh-gr-positive",
        name_zh: "理光 GR 正片 (Positive)",
        short_label: "GR正",
        brand: FilmBrand::RicohPentax,
        is_monochrome: false,
        tagline: "扫街之王 · 硬朗暗部、高饱和青红与立体感",
        best_for: "城市扫街 / 强光影 / 街头随拍",
        default_strength: 0.92,
        default_grain: 14.0,
        default_grain_size: 0.92,
        default_halation: 10.0,
        default_bloom: 6.0,
        default_skin_protect: 0.56,
        sweet_spot_ev: -0.08,
        sweet_spot_temp: -2.0,
        halation: HalationProfile {
            threshold: 0.76,
            tint: [1.00, 0.28, 0.06],
            radius: 0.85,
        },
        grain: GrainProfile {
            size: 0.90,
            chroma: 0.22,
            monochrome: false,
        },
        swatch_colors: [0x12263A, 0xC83E37, 0xE5B25D],
    },
    FilmStockMeta {
        id: "ricoh-gr-negative",
        name_zh: "理光 GR 负片 (Negative)",
        short_label: "GR负",
        brand: FilmBrand::RicohPentax,
        is_monochrome: false,
        tagline: "轻柔奶油褪色 · 松弛呼吸感与胶片留白",
        best_for: "日常随拍 / 室内咖啡 / 柔和人像",
        default_strength: 0.90,
        default_grain: 18.0,
        default_grain_size: 0.94,
        default_halation: 12.0,
        default_bloom: 14.0,
        default_skin_protect: 0.64,
        sweet_spot_ev: 0.14,
        sweet_spot_temp: 3.0,
        halation: HalationProfile {
            threshold: 0.74,
            tint: [1.00, 0.38, 0.14],
            radius: 0.90,
        },
        grain: GrainProfile {
            size: 0.92,
            chroma: 0.24,
            monochrome: false,
        },
        swatch_colors: [0x4F5D5A, 0xC9A88E, 0xEFE4D4],
    },
    FilmStockMeta {
        id: "pentax-harubeni",
        name_zh: "宾得 春红 (Harubeni)",
        short_label: "春红",
        brand: FilmBrand::RicohPentax,
        is_monochrome: false,
        tagline: "K-3 III 季节限定 · 樱粉淡雅高光与薄雾春色",
        best_for: "花卉人像 / 樱花春日 / 清新晴空",
        default_strength: 0.88,
        default_grain: 10.0,
        default_grain_size: 0.84,
        default_halation: 10.0,
        default_bloom: 18.0,
        default_skin_protect: 0.70,
        sweet_spot_ev: 0.20,
        sweet_spot_temp: 2.0,
        halation: HalationProfile {
            threshold: 0.74,
            tint: [1.00, 0.54, 0.48],
            radius: 0.92,
        },
        grain: GrainProfile {
            size: 0.82,
            chroma: 0.16,
            monochrome: false,
        },
        swatch_colors: [0x6B8E9B, 0xE6A4B4, 0xFAF0EE],
    },
    // --- MONOCHROME CLASSICS (3) ---
    FilmStockMeta {
        id: "kodak-trix-400",
        name_zh: "柯达 Tri-X 400 黑白",
        short_label: "TX400",
        brand: FilmBrand::Monochrome,
        is_monochrome: true,
        tagline: "经典银盐纪实 · 粗犷有机颗粒与深厚影调",
        best_for: "纪实人文 / 街头情绪 / 肖像",
        default_strength: 1.0,
        default_grain: 42.0,
        default_grain_size: 1.24,
        default_halation: 14.0,
        default_bloom: 10.0,
        default_skin_protect: 0.0,
        sweet_spot_ev: 0.0,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.72,
            tint: [1.00, 0.97, 0.92],
            radius: 0.88,
        },
        grain: GrainProfile {
            size: 1.26,
            chroma: 0.0,
            monochrome: true,
        },
        swatch_colors: [0x171614, 0x77736C, 0xEFEAE0],
    },
    FilmStockMeta {
        id: "fuji-acros-100",
        name_zh: "富士 Acros 100 细腻黑白",
        short_label: "ACROS",
        brand: FilmBrand::Monochrome,
        is_monochrome: true,
        tagline: "极致细腻颗粒 · 丝滑高光与柔和肤质层次",
        best_for: "细腻肖像 / 建筑线条 / 静物",
        default_strength: 1.0,
        default_grain: 14.0,
        default_grain_size: 0.78,
        default_halation: 8.0,
        default_bloom: 10.0,
        default_skin_protect: 0.0,
        sweet_spot_ev: 0.04,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.78,
            tint: [0.98, 0.99, 1.00],
            radius: 0.82,
        },
        grain: GrainProfile {
            size: 0.76,
            chroma: 0.0,
            monochrome: true,
        },
        swatch_colors: [0x16191C, 0x7A8086, 0xECF0F2],
    },
    FilmStockMeta {
        id: "ricoh-gr-hibw",
        name_zh: "理光 GR 高对比黑白",
        short_label: "HiBW",
        brand: FilmBrand::Monochrome,
        is_monochrome: true,
        tagline: "森山大道式粗颗粒高反差 · 街头戏剧张力",
        best_for: "硬光街头 / 几何阴影 / 强情绪纪实",
        default_strength: 1.0,
        default_grain: 52.0,
        default_grain_size: 1.32,
        default_halation: 12.0,
        default_bloom: 8.0,
        default_skin_protect: 0.0,
        sweet_spot_ev: -0.10,
        sweet_spot_temp: 0.0,
        halation: HalationProfile {
            threshold: 0.68,
            tint: [1.00, 0.99, 0.96],
            radius: 0.90,
        },
        grain: GrainProfile {
            size: 1.34,
            chroma: 0.0,
            monochrome: true,
        },
        swatch_colors: [0x090909, 0x525252, 0xF5F5F5],
    },
];

pub fn find_builtin_film(id: &str) -> Option<&'static FilmStockMeta> {
    let key = id.trim();
    BUILTIN_FILM_STOCKS.iter().find(|s| s.id == key)
}

pub fn film_display_name(film_id: &str) -> String {
    if let Some(meta) = find_builtin_film(film_id) {
        return meta.name_zh.to_string();
    }
    if let Some(raw_path) = film_id.strip_prefix("custom:") {
        return Path::new(raw_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("自定义 LUT")
            .to_string();
    }
    "原片直出".to_string()
}

pub fn halation_profile_for_film(film_id: &str) -> HalationProfile {
    find_builtin_film(film_id)
        .map(|s| s.halation)
        .unwrap_or_default()
}

pub fn grain_profile_for_film(film_id: &str) -> GrainProfile {
    find_builtin_film(film_id)
        .map(|s| s.grain)
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub enum CompiledFilmTransform {
    CubeLut(Arc<RgbCubeLut>),
    Parametric(&'static str),
}

/// Resolves a `film_id` (built-in embedded 3D LUT, built-in parametric profile, or `custom:<path>`)
/// into a fast, thread-safe transform ready for baking into `ColorLut3D` or full-res evaluation.
pub fn resolve_film_transform(film_id: &str) -> Option<CompiledFilmTransform> {
    let key = film_id.trim();
    if key.is_empty() {
        return None;
    }
    if let Some(lut) = embedded_luts().get(key) {
        return Some(CompiledFilmTransform::CubeLut(lut.clone()));
    }
    if let Some(meta) = find_builtin_film(key) {
        return Some(CompiledFilmTransform::Parametric(meta.id));
    }
    if let Some(path_str) = key.strip_prefix("custom:")
        && let Ok(lut) = load_external_lut_cached(Path::new(path_str))
    {
        return Some(CompiledFilmTransform::CubeLut(lut));
    }
    None
}

impl CompiledFilmTransform {
    #[inline]
    pub fn eval_srgb(&self, srgb: [f32; 3]) -> [f32; 3] {
        match self {
            Self::CubeLut(lut) => lut.sample_srgb(srgb),
            Self::Parametric(id) => eval_parametric_film_srgb(id, srgb),
        }
    }
}

/// Soft color-space skin protection (used inside 33³ LUT when no neural face mask is attached,
/// and blended gently alongside pixel-accurate MediaPipe face masks when NPU AI is active).
#[inline]
pub fn blend_skin_protected_srgb(before: [f32; 3], after: [f32; 3], protect: f32) -> [f32; 3] {
    if protect <= 1e-4 {
        return after;
    }
    let lin_b = [
        srgb_to_linear_f32(before[0]),
        srgb_to_linear_f32(before[1]),
        srgb_to_linear_f32(before[2]),
    ];
    let lab_b = linear_srgb_to_oklab(lin_b);
    let chroma = lab_b[1].hypot(lab_b[2]);
    if chroma < 0.018 || lab_b[0] < 0.22 || lab_b[0] > 0.94 {
        return after;
    }
    let hue = lab_b[2].atan2(lab_b[1]); // ~0.82 rad (47 deg) for human peach/skin
    let mut d = (hue - 0.80).abs();
    if d > std::f32::consts::PI {
        d = 2.0 * std::f32::consts::PI - d;
    }
    let hue_w = (-(d / 0.42).powi(2)).exp();
    let chroma_w = ((chroma - 0.018) / 0.05).clamp(0.0, 1.0) * (1.0 - ((chroma - 0.14) / 0.08).clamp(0.0, 1.0));
    let mask = (hue_w * chroma_w * protect.clamp(0.0, 1.0) * 0.62).clamp(0.0, 0.72);
    if mask < 1e-4 {
        return after;
    }
    // Preserve hue & moderate luminance gently while keeping ~38%+ of film tonal character
    [
        after[0] * (1.0 - mask) + before[0] * mask,
        after[1] * (1.0 - mask) + before[1] * mask,
        after[2] * (1.0 - mask) + before[2] * mask,
    ]
}

// --- Original Calibrated Parametric Film & Camera Color Science ---

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn print_density_curve(x: f32, contrast: f32, toe: f32, shoulder: f32, gamma: f32, black_pt: f32) -> f32 {
    let x = x.max(0.0);
    let gain = 1.15 + 0.52 * contrast;
    let mut y = 1.0 - (-x * gain).exp();
    let norm = 1.0 / (1.0 + shoulder * 0.22);
    y = (y / (1.0 + shoulder * 0.22 * y) / norm).clamp(0.0, 1.0);
    let c = contrast.max(0.5);
    let yc = y.clamp(1e-6, 1.0).powf(c);
    let oc = (1.0 - y).clamp(1e-6, 1.0).powf(c);
    y = yc / (yc + oc);
    y += toe * 0.095 * (-y * 7.2).exp() * (1.0 - y);
    let crush = (1.0 - toe) * 0.52;
    let sh = 1.0 - smoothstep(0.0, 0.28, y);
    y = y.clamp(0.0, 1.0).powf(1.0 + crush * sh);
    y = y.clamp(0.0, 1.0).powf(gamma);
    (black_pt + (1.0 - black_pt) * y).clamp(0.0, 1.0)
}

#[inline]
fn hue_weight(hue_rad: f32, center_deg: f32, width_deg: f32) -> f32 {
    let c = center_deg.to_radians();
    let w = width_deg.to_radians().max(0.05);
    let mut d = (hue_rad - c).abs();
    if d > std::f32::consts::PI {
        d = 2.0 * std::f32::consts::PI - d;
    }
    (-(d / w).powi(2)).exp()
}

#[inline]
fn rotate_oklab_ab(a: f32, b: f32, deg: f32) -> (f32, f32) {
    let rad = deg.to_radians();
    let (s, c) = rad.sin_cos();
    (a * c - b * s, a * s + b * c)
}

fn eval_parametric_film_srgb(id: &str, srgb: [f32; 3]) -> [f32; 3] {
    let lin = [
        srgb_to_linear_f32(srgb[0]),
        srgb_to_linear_f32(srgb[1]),
        srgb_to_linear_f32(srgb[2]),
    ];

    match id {
        // Kodak Tri-X 400: warm silver-gelatin documentary punch (MIT halation tonal curve DNA)
        "kodak-trix-400" => {
            let y_lin = (0.31 * lin[0] + 0.58 * lin[1] + 0.11 * lin[2]) * 1.18;
            let mut y = print_density_curve(y_lin, 1.28, 0.14, 0.42, 1.00, 0.008);
            y = (0.5 + (y - 0.5) * 1.10).clamp(0.0, 1.0);
            // Warm baryta silver-paper cream tint
            let r = linear_to_srgb_f32((y * 1.028).min(1.0));
            let g = linear_to_srgb_f32(y);
            let b = linear_to_srgb_f32(y * 0.945);
            [r, g, b]
        }

        // Fujifilm Acros 100: orthopanchromatic smooth highlight rolloff, subtle cool-neutral silver
        "fuji-acros-100" => {
            // Orthopanchromatic bias: slight red sensitivity lift for flattering skin, deeper sky
            let y_lin = (0.35 * lin[0] + 0.57 * lin[1] + 0.08 * lin[2]) * 1.12;
            let y = print_density_curve(y_lin, 1.18, 0.22, 0.52, 0.98, 0.004);
            let r = linear_to_srgb_f32(y * 0.992);
            let g = linear_to_srgb_f32(y);
            let b = linear_to_srgb_f32((y * 1.012).min(1.0));
            [r, g, b]
        }

        // Leica M9 Monochrom: sculpted micro-contrast, deep clean blacks, creamy upper midtones
        "leica-monochrom" => {
            let y_lin = (0.28 * lin[0] + 0.62 * lin[1] + 0.10 * lin[2]) * 1.14;
            let mut y = print_density_curve(y_lin, 1.32, 0.16, 0.48, 0.97, 0.002);
            // Creamy highlight glide
            y = (y + 0.03 * y * (1.0 - y)).clamp(0.0, 1.0);
            let s = linear_to_srgb_f32(y);
            [s, s, (s * 0.994).clamp(0.0, 1.0)]
        }

        // Ricoh GR Hi-Contrast B&W (Daido Moriyama street grit)
        "ricoh-gr-hibw" => {
            let y_lin = (0.33 * lin[0] + 0.57 * lin[1] + 0.10 * lin[2]) * 1.16;
            let mut y = print_density_curve(y_lin, 1.62, 0.04, 0.34, 1.02, 0.002);
            y = (0.5 + (y - 0.5) * 1.24).clamp(0.0, 1.0);
            let s = linear_to_srgb_f32(y);
            [s, s, s]
        }

        // Leica M9 Kodak KAF-18500 CCD Color: deep cobalt blues, velvety crimson reds, sculpted contrast
        "leica-m9-ccd" => {
            let mat = [
                [1.08, -0.05, -0.03],
                [-0.03, 1.04, -0.01],
                [-0.02, -0.06, 1.08],
            ];
            let mixed = mat3_mul_vec(&mat, lin);
            let mut rgb = [
                print_density_curve(mixed[0] * 1.06, 1.16, 0.16, 0.42, 0.98, 0.003),
                print_density_curve(mixed[1] * 1.05, 1.16, 0.16, 0.42, 1.00, 0.003),
                print_density_curve(mixed[2] * 1.04, 1.17, 0.15, 0.44, 1.02, 0.003),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let hue = lab[2].atan2(lab[1]);
            let chroma = lab[1].hypot(lab[2]);
            let w_blue = hue_weight(hue, -110.0, 36.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_red = hue_weight(hue, 26.0, 28.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_green = hue_weight(hue, 142.0, 36.0) * (chroma * 5.0).clamp(0.0, 1.0);
            // Deepen blues & velvety reds (signature M9 CCD density!)
            lab[0] = (lab[0] - 0.048 * w_blue * lab[0] - 0.022 * w_red * lab[0]).clamp(0.0, 1.0);
            let (ra, rb) = rotate_oklab_ab(lab[1], lab[2], -4.5 * w_green + 3.5 * w_blue);
            let sat = 1.05 + 0.12 * w_red + 0.10 * w_blue - 0.08 * w_green;
            lab[1] = ra * sat;
            lab[2] = rb * sat;
            // Subtle warm ivory highlight kiss
            let hi = smoothstep(0.55, 0.95, lab[0]);
            lab[2] += 0.008 * hi;
            rgb = oklab_to_linear_srgb(lab);
            [
                linear_to_srgb_f32(rgb[0]),
                linear_to_srgb_f32(rgb[1]),
                linear_to_srgb_f32(rgb[2]),
            ]
        }

        // Fujifilm Classic Chrome: documentary muted saturation, deep cyan-shifted sky, firm shadow rolloff
        "fuji-classic-chrome" => {
            let mut rgb = [
                print_density_curve(lin[0] * 1.04, 1.15, 0.12, 0.45, 0.99, 0.006),
                print_density_curve(lin[1] * 1.05, 1.15, 0.13, 0.45, 1.00, 0.006),
                print_density_curve(lin[2] * 1.04, 1.14, 0.14, 0.46, 1.02, 0.007),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let hue = lab[2].atan2(lab[1]);
            let chroma = lab[1].hypot(lab[2]);
            let w_blue = hue_weight(hue, -110.0, 38.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_green = hue_weight(hue, 140.0, 40.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_red = hue_weight(hue, 28.0, 30.0) * (chroma * 5.0).clamp(0.0, 1.0);
            // Shift sky toward desaturated cyan-teal, calm greens & reds for magazine documentary tone
            let (ra, rb) = rotate_oklab_ab(lab[1], lab[2], -12.0 * w_blue - 6.0 * w_green + 5.0 * w_red);
            let sat = 0.88 - 0.12 * w_green - 0.08 * w_red + 0.04 * w_blue;
            lab[0] = (lab[0] - 0.045 * w_blue * lab[0]).clamp(0.0, 1.0);
            // Subtle cool shadow + warm paper highlight
            let sh = (1.0 - smoothstep(0.08, 0.42, lab[0])).powi(2);
            let hi = smoothstep(0.55, 0.94, lab[0]);
            lab[1] = ra * sat - 0.007 * sh + 0.003 * hi;
            lab[2] = rb * sat - 0.009 * sh + 0.009 * hi;
            rgb = oklab_to_linear_srgb(lab);
            [
                linear_to_srgb_f32(rgb[0]),
                linear_to_srgb_f32(rgb[1]),
                linear_to_srgb_f32(rgb[2]),
            ]
        }

        // Fujifilm Classic Negative (Superia retro): deep cyan-green shadows, coral-amber highlights, punchy S
        "fuji-classic-neg" => {
            let mut rgb = [
                print_density_curve(lin[0] * 1.05, 1.24, 0.11, 0.44, 0.98, 0.009),
                print_density_curve(lin[1] * 1.05, 1.23, 0.14, 0.44, 0.99, 0.011),
                print_density_curve(lin[2] * 1.03, 1.22, 0.13, 0.46, 1.03, 0.010),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let hue = lab[2].atan2(lab[1]);
            let chroma = lab[1].hypot(lab[2]);
            let w_green = hue_weight(hue, 138.0, 42.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_red = hue_weight(hue, 26.0, 32.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_blue = hue_weight(hue, -112.0, 38.0) * (chroma * 5.0).clamp(0.0, 1.0);
            // Classic Neg signature: emerald-cyan greens, rust-coral reds, slightly teal skies
            let (ra, rb) = rotate_oklab_ab(lab[1], lab[2], 14.0 * w_green + 10.0 * w_red - 9.0 * w_blue);
            let sat = 0.96 - 0.10 * w_green + 0.08 * w_red;
            let sh = (1.0 - smoothstep(0.06, 0.48, lab[0])).powf(1.5);
            let hi = smoothstep(0.54, 0.94, lab[0]);
            lab[1] = ra * sat - 0.018 * sh + 0.011 * hi;
            lab[2] = rb * sat - 0.005 * sh + 0.016 * hi;
            rgb = oklab_to_linear_srgb(lab);
            [
                linear_to_srgb_f32(rgb[0]),
                linear_to_srgb_f32(rgb[1]),
                linear_to_srgb_f32(rgb[2]),
            ]
        }

        // Ricoh GR Positive Film: crisp punchy shadows, iconic saturated crimson/cobalt, slight cool street cast
        "ricoh-gr-positive" => {
            let mat = [
                [1.07, -0.04, -0.03],
                [-0.02, 1.03, -0.01],
                [-0.02, -0.03, 1.05],
            ];
            let mixed = mat3_mul_vec(&mat, lin);
            let mut rgb = [
                print_density_curve(mixed[0] * 1.03, 1.28, 0.09, 0.40, 1.00, 0.003),
                print_density_curve(mixed[1] * 1.04, 1.27, 0.10, 0.40, 0.99, 0.004),
                print_density_curve(mixed[2] * 1.05, 1.26, 0.11, 0.42, 0.98, 0.005),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let hue = lab[2].atan2(lab[1]);
            let chroma = lab[1].hypot(lab[2]);
            let w_blue = hue_weight(hue, -110.0, 40.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_red = hue_weight(hue, 26.0, 30.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let (ra, rb) = rotate_oklab_ab(lab[1], lab[2], -7.0 * w_blue - 3.0 * w_red);
            let sat = 1.14 + 0.10 * w_red + 0.08 * w_blue;
            let sh = (1.0 - smoothstep(0.05, 0.36, lab[0])).powi(2);
            lab[1] = ra * sat - 0.010 * sh;
            lab[2] = rb * sat - 0.011 * sh;
            rgb = oklab_to_linear_srgb(lab);
            [
                linear_to_srgb_f32(rgb[0]),
                linear_to_srgb_f32(rgb[1]),
                linear_to_srgb_f32(rgb[2]),
            ]
        }

        // Ricoh GR Negative Film: airy matte toe, soft pastel highlights, gentle nostalgic cream
        "ricoh-gr-negative" => {
            let mut rgb = [
                print_density_curve(lin[0] * 1.08, 1.04, 0.28, 0.54, 0.96, 0.016),
                print_density_curve(lin[1] * 1.08, 1.04, 0.28, 0.54, 0.97, 0.017),
                print_density_curve(lin[2] * 1.05, 1.03, 0.26, 0.56, 1.00, 0.015),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let sh = (1.0 - smoothstep(0.10, 0.45, lab[0])).powf(1.4);
            let hi = smoothstep(0.55, 0.96, lab[0]);
            lab[1] = lab[1] * 0.90 - 0.004 * sh + 0.004 * hi;
            lab[2] = lab[2] * 0.90 + 0.003 * sh + 0.012 * hi;
            rgb = oklab_to_linear_srgb(lab);
            [
                linear_to_srgb_f32(rgb[0]),
                linear_to_srgb_f32(rgb[1]),
                linear_to_srgb_f32(rgb[2]),
            ]
        }

        // Pentax K-3 III Harubeni (Spring Crimson / Cherry-Blossom seasonal tone)
        "pentax-harubeni" => {
            let mut rgb = [
                print_density_curve(lin[0] * 1.10, 1.05, 0.26, 0.55, 0.95, 0.012),
                print_density_curve(lin[1] * 1.07, 1.05, 0.25, 0.54, 0.97, 0.012),
                print_density_curve(lin[2] * 1.08, 1.04, 0.25, 0.55, 0.98, 0.014),
            ];
            let mut lab = linear_srgb_to_oklab(rgb);
            let hue = lab[2].atan2(lab[1]);
            let chroma = lab[1].hypot(lab[2]);
            let w_pink = hue_weight(hue, 12.0, 38.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let w_blue = hue_weight(hue, -110.0, 42.0) * (chroma * 5.0).clamp(0.0, 1.0);
            let hi = smoothstep(0.50, 0.95, lab[0]);
            let (ra, rb) = rotate_oklab_ab(lab[1], lab[2], -6.0 * w_blue);
            let sat = 0.92 + 0.14 * w_pink - 0.10 * w_blue;
            // Airy blossom pink-rose tint in upper midtones & highlights
            lab[1] = ra * sat + 0.012 * hi;
            lab[2] = rb * sat + 0.004 * hi - 0.006 * (1.0 - hi);
            rgb = oklab_to_linear_srgb(lab);
            let y_out = luma_rec709(rgb[0], rgb[1], rgb[2]);
            let lift = 0.015 * (1.0 - y_out).powi(2);
            [
                linear_to_srgb_f32((rgb[0] + lift).min(1.0)),
                linear_to_srgb_f32((rgb[1] + lift).min(1.0)),
                linear_to_srgb_f32((rgb[2] + lift * 1.08).min(1.0)),
            ]
        }

        _ => srgb,
    }
}
