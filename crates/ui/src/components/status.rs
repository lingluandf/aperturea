//! Unified reusable status presentation components:
//! `empty_state_card`, `loading_state_card`, `error_state_card`, and `retry_button`.
//! Ensures Gallery, Viewer, Video, and error recovery share identical visual rhythm and tokens.

use gpui::prelude::*;
use gpui::{Div, ElementId, FontWeight, SharedString, Stateful, div, px};

use crate::components::button::{primary_button, svg_icon};
use crate::icons;
use crate::theme::{ThemePalette, tokens, with_alpha};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTone {
    Accent,
    Neutral,
    Error,
}

/// Core unified status card container using centralized design tokens.
/// Callers can chain `.child(...)` to attach primary/secondary action buttons.
pub fn status_card(
    icon: &'static [u8],
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    tone: StatusTone,
    palette: &ThemePalette,
) -> Div {
    let title_str: SharedString = title.into();
    let sub_str: SharedString = subtitle.into();
    let (badge_bg, icon_color) = match tone {
        StatusTone::Accent => (gpui::Hsla::from(palette.accent_soft), palette.accent),
        StatusTone::Neutral => (gpui::Hsla::from(palette.pill_bg), palette.text_secondary),
        StatusTone::Error => (with_alpha(palette.danger_hover, 0.16), palette.danger_hover),
    };

    let mut card = div()
        .max_w(px(448.0))
        .p(px(tokens::SPACE_CARD))
        .rounded(px(tokens::RADIUS_CARD))
        .bg(with_alpha(palette.surface, 0.92))
        .border_1()
        .border_color(palette.border_subtle)
        .shadow_md()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .child(
            div()
                .size(px(48.0))
                .rounded(px(12.0))
                .bg(badge_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(icon, 24.0, icon_color)),
        )
        .child(
            div()
                .text_size(px(tokens::FONT_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title_str),
        );

    if !sub_str.is_empty() {
        card = card.child(
            div()
                .text_size(px(tokens::FONT_BODY))
                .text_color(palette.text_secondary)
                .child(sub_str),
        );
    }

    card
}

/// Unified empty / welcome / filtered-empty state card.
pub fn empty_state_card(
    icon: &'static [u8],
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    palette: &ThemePalette,
) -> Div {
    status_card(icon, title, subtitle, StatusTone::Accent, palette)
}

/// Unified loading / scanning placeholder card.
pub fn loading_state_card(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    palette: &ThemePalette,
) -> Div {
    status_card(
        icons::ICON_IMAGE_DIM,
        title,
        subtitle,
        StatusTone::Neutral,
        palette,
    )
}

/// Unified decode / media / service error card.
pub fn error_state_card(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    palette: &ThemePalette,
) -> Div {
    status_card(
        icons::ICON_WARNING,
        title,
        detail,
        StatusTone::Error,
        palette,
    )
}

/// Standardized retry CTA paired with `error_state_card`.
pub fn retry_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    palette: &ThemePalette,
) -> Stateful<Div> {
    primary_button(id, label, Some(icons::ICON_ROTATE_CW), palette)
}
