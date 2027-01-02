//! Fluent Darkroom & Light color palettes and centralized design tokens.

use gpui::{Hsla, Rgba, rgb, rgba};
use lumaview_core::config::ThemeMode;
use lumaview_core::formats::CameraBrandHint;

/// Centralized geometry, typography, and spacing design tokens shared across all views.
pub mod tokens {
    pub const RADIUS_WINDOW: f32 = 12.0;
    pub const RADIUS_MODAL: f32 = 14.0;
    pub const RADIUS_CARD: f32 = 14.0;
    pub const RADIUS_CONTROL: f32 = 8.0;
    pub const RADIUS_PILL: f32 = 999.0;

    pub const BUTTON_HEIGHT: f32 = 30.0;
    pub const FONT_TITLE: f32 = 16.0;
    pub const FONT_SECTION: f32 = 13.5;
    pub const FONT_BODY: f32 = 12.5;
    pub const FONT_CAPTION: f32 = 11.5;

    pub const SPACE_SM: f32 = 8.0;
    pub const SPACE_MD: f32 = 12.0;
    pub const SPACE_CARD: f32 = 24.0;
}

#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub outer_bg: Rgba,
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
            outer_bg: rgb(0x10131A),
            canvas_bg: rgb(0x161922),
            chrome_bg: rgba(0x10131AF7),
            surface: rgb(0x1E222E),
            surface_elevated: rgb(0x262B38),
            pill_bg: rgb(0x242936),
            pill_hover: rgb(0x2F3545),
            pill_active: rgb(0x3B4254),
            border: rgb(0x3E4556),
            border_subtle: rgba(0xFFFFFF16),
            accent: rgb(0x8B7CF6),
            accent_soft: rgba(0x7C6AF72A),
            accent_glow: rgba(0x9E8CFC5C),
            text_primary: rgb(0xF3F5FA),
            text_secondary: rgb(0xA9B2C3),
            text_muted: rgb(0x7C8598),
            danger_hover: rgb(0xE81123),
            backdrop: rgba(0x090B10B0),
            slider_track: rgb(0x3C4354),
            badge_bg: rgba(0x0E1118DC),
            badge_text: rgb(0xF4F7FB),
            is_dark: true,
        },
        ThemeMode::Light => ThemePalette {
            outer_bg: rgb(0xEEF1F6),
            canvas_bg: rgb(0xFAFBFD),
            chrome_bg: rgba(0xEEF1F6FA),
            surface: rgb(0xFFFFFF),
            surface_elevated: rgb(0xF4F6FA),
            pill_bg: rgb(0xE4E8F0),
            pill_hover: rgb(0xD8DEEA),
            pill_active: rgb(0xCAD2E2),
            border: rgb(0xC8D0DF),
            border_subtle: rgba(0x0F172A16),
            accent: rgb(0x6355E8),
            accent_soft: rgba(0x6355E81E),
            accent_glow: rgba(0x6355E844),
            text_primary: rgb(0x161B26),
            text_secondary: rgb(0x4B5568),
            text_muted: rgb(0x6F7A8E),
            danger_hover: rgb(0xDC2626),
            backdrop: rgba(0x0F172A5C),
            slider_track: rgb(0xC5CDDC),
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
