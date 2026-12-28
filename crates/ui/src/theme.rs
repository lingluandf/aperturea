//! Fluent Darkroom & Light color palettes faithfully matching the user's reference screenshot.

use gpui::{Hsla, Rgba, rgb, rgba};
use lumaview_core::config::ThemeMode;
use lumaview_core::formats::CameraBrandHint;

#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub canvas_bg: Rgba,
    pub chrome_bg: Rgba,
    pub surface: Rgba,
    pub surface_elevated: Rgba,
    pub pill_bg: Rgba,
    pub pill_hover: Rgba,
    pub pill_active: Rgba,
    pub border: Rgba,
    pub border_subtle: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub accent_glow: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub danger_hover: Rgba,
    pub backdrop: Rgba,
    pub slider_track: Rgba,
    pub badge_bg: Rgba,
    pub is_dark: bool,
}

pub fn palette_for(mode: ThemeMode) -> ThemePalette {
    match mode {
        ThemeMode::Dark => ThemePalette {
            canvas_bg: rgb(0x1D2024),
            chrome_bg: rgba(0x1D2024F2),
            surface: rgb(0x25292E),
            surface_elevated: rgb(0x2B3036),
            pill_bg: rgb(0x2C3036),
            pill_hover: rgb(0x363C44),
            pill_active: rgb(0x414852),
            border: rgb(0x3C424B),
            border_subtle: rgba(0xFFFFFF14),
            accent: rgb(0x4C8DFF),
            accent_soft: rgba(0x4C8DFF28),
            accent_glow: rgba(0x5B9BFF55),
            text_primary: rgb(0xF0F2F5),
            text_secondary: rgb(0xA4ACB8),
            text_muted: rgb(0x737C88),
            danger_hover: rgb(0xE81123),
            backdrop: rgba(0x0B0D1199),
            slider_track: rgb(0x49505A),
            badge_bg: rgba(0x121519CC),
            is_dark: true,
        },
        ThemeMode::Light => ThemePalette {
            canvas_bg: rgb(0xF3F5F8),
            chrome_bg: rgba(0xF3F5F8F2),
            surface: rgb(0xFFFFFF),
            surface_elevated: rgb(0xF8F9FB),
            pill_bg: rgb(0xE8ECF1),
            pill_hover: rgb(0xDCE2EA),
            pill_active: rgb(0xCFD7E2),
            border: rgb(0xCDD5DF),
            border_subtle: rgba(0x00000012),
            accent: rgb(0x1A73E8),
            accent_soft: rgba(0x1A73E820),
            accent_glow: rgba(0x1A73E844),
            text_primary: rgb(0x1C2128),
            text_secondary: rgb(0x57606A),
            text_muted: rgb(0x8C959F),
            danger_hover: rgb(0xE81123),
            backdrop: rgba(0x0F172A55),
            slider_track: rgb(0xC6CFD9),
            badge_bg: rgba(0x1C2128CC),
            is_dark: false,
        },
    }
}

pub fn brand_accent(brand: CameraBrandHint) -> Option<Rgba> {
    match brand {
        CameraBrandHint::Nikon => Some(rgb(0xF5B700)),
        CameraBrandHint::Canon => Some(rgb(0xE53935)),
        CameraBrandHint::Sony => Some(rgb(0xF97316)),
        CameraBrandHint::Fujifilm => Some(rgb(0x2EBD59)),
        CameraBrandHint::Leica => Some(rgb(0xDC2626)),
        CameraBrandHint::Olympus => Some(rgb(0x38BDF8)),
        CameraBrandHint::Panasonic => Some(rgb(0x3B82F6)),
        CameraBrandHint::Hasselblad => Some(rgb(0xCBD5E1)),
        CameraBrandHint::PhaseOne => Some(rgb(0x60A5FA)),
        CameraBrandHint::Pentax => Some(rgb(0xA3E635)),
        _ => None,
    }
}

pub fn with_alpha(c: Rgba, alpha: f32) -> Hsla {
    let mut h: Hsla = c.into();
    h.a = (h.a * alpha).clamp(0.0, 1.0);
    h
}
