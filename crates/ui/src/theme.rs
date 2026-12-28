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
    pub badge_text: Rgba,
    pub is_dark: bool,
}

pub fn palette_for(mode: ThemeMode) -> ThemePalette {
    match mode {
        ThemeMode::Dark => ThemePalette {
            canvas_bg: rgb(0x1D2024),
            chrome_bg: rgba(0x1D2024F5),
            surface: rgb(0x252A30),
            surface_elevated: rgb(0x2D333B),
            pill_bg: rgb(0x2C3138),
            pill_hover: rgb(0x383F48),
            pill_active: rgb(0x454D58),
            border: rgb(0x474F5B),
            border_subtle: rgba(0xFFFFFF18),
            accent: rgb(0x4C8DFF),
            accent_soft: rgba(0x4C8DFF28),
            accent_glow: rgba(0x5B9BFF55),
            text_primary: rgb(0xF2F4F8),
            text_secondary: rgb(0xB2BAC6),
            text_muted: rgb(0x8D96A4),
            danger_hover: rgb(0xE81123),
            backdrop: rgba(0x0B0D11A6),
            slider_track: rgb(0x49505A),
            badge_bg: rgba(0x101318DC),
            badge_text: rgb(0xF4F7FB),
            is_dark: true,
        },
        ThemeMode::Light => ThemePalette {
            canvas_bg: rgb(0xF5F7FA),
            chrome_bg: rgba(0xEAEFF5FA),
            surface: rgb(0xFFFFFF),
            surface_elevated: rgb(0xF8FAFC),
            pill_bg: rgb(0xE2E8F0),
            pill_hover: rgb(0xD4DCE6),
            pill_active: rgb(0xC6D1DF),
            border: rgb(0xC3CDD9),
            border_subtle: rgba(0x0F172A18),
            accent: rgb(0x1A73E8),
            accent_soft: rgba(0x1A73E820),
            accent_glow: rgba(0x1A73E844),
            text_primary: rgb(0x1A2027),
            text_secondary: rgb(0x4B5563),
            text_muted: rgb(0x6B7280),
            danger_hover: rgb(0xDC2626),
            backdrop: rgba(0x0F172A5C),
            slider_track: rgb(0xC2CCD8),
            badge_bg: rgba(0x14181FD8),
            badge_text: rgb(0xF8FAFC),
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
