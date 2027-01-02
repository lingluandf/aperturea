//! Animated Fluent icon buttons, pill buttons, and menu row helpers.

use gpui::prelude::*;
use gpui::{AnyElement, Div, ElementId, Rgba, SharedString, Stateful, div, px, svg};

use crate::theme::ThemePalette;

pub fn svg_icon(data: &'static [u8], size_px: f32, color: Rgba) -> impl IntoElement {
    svg()
        .data(data)
        .size(px(size_px))
        .text_color(color)
        .flex_shrink_0()
}

/// Monochrome SVG icon with an explicit color and a group-hover color override.
/// Note: GPUI `svg()` requires explicit `.text_color(...)` on the SVG element itself
/// (omitting it leaves `style.text.color == None` and renders nothing).
pub fn svg_icon_group_hover(
    data: &'static [u8],
    size_px: f32,
    color: Rgba,
    group_name: impl Into<SharedString>,
    hover_color: Rgba,
) -> impl IntoElement {
    svg()
        .data(data)
        .size(px(size_px))
        .text_color(color)
        .group_hover(group_name, move |s| s.text_color(hover_color))
        .flex_shrink_0()
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    icon_button_state(id, icon, active, false, false, palette)
}

pub fn icon_button_disabled(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    disabled: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    icon_button_state(id, icon, active, disabled, false, palette)
}

pub fn danger_icon_button(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    disabled: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    icon_button_state(id, icon, false, disabled, true, palette)
}

fn icon_button_state(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    disabled: bool,
    danger: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let bg = if active && !disabled {
        palette.accent_soft
    } else {
        gpui::rgba(0x00000000)
    };
    let fg = if disabled {
        palette.text_muted
    } else if active {
        if palette.is_dark {
            gpui::rgb(0xC4B5FD)
        } else {
            palette.accent
        }
    } else {
        palette.text_primary
    };
    let hover_bg = if danger {
        crate::theme::with_alpha(palette.danger_hover, 0.22)
    } else if active {
        crate::theme::with_alpha(palette.accent, if palette.is_dark { 0.34 } else { 0.22 })
    } else {
        palette.pill_hover.into()
    };
    let danger_fg = if palette.is_dark {
        gpui::rgb(0xFF7B7B)
    } else {
        gpui::rgb(0xDC2626)
    };
    let el_id: ElementId = id.into();
    let danger_group =
        (danger && !disabled).then(|| SharedString::from(format!("danger-btn-{el_id:?}")));
    let mut btn = div()
        .id(el_id)
        .w(px(32.0))
        .h(px(30.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(if active && !disabled {
            palette.accent
        } else {
            gpui::rgba(0x00000000)
        });

    if let Some(ref grp) = danger_group {
        btn = btn.group(grp.clone());
    }

    if disabled {
        btn = btn.opacity(0.36).cursor_default();
    } else {
        let active_bg = palette.pill_active;
        btn = btn
            .cursor_pointer()
            .hover(move |s| {
                let s = s.bg(hover_bg);
                if danger { s.text_color(danger_fg) } else { s }
            })
            .active(move |s| s.bg(active_bg).pt(px(1.0)));
    }
    if let Some(grp) = danger_group {
        btn.child(svg_icon_group_hover(icon, 15.5, fg, grp, danger_fg))
    } else {
        btn.child(svg_icon(icon, 15.5, fg))
    }
}

pub fn toolbar_divider(palette: &ThemePalette) -> AnyElement {
    div()
        .w(px(1.0))
        .h(px(18.0))
        .mx(px(4.0))
        .bg(palette.border_subtle)
        .flex_shrink_0()
        .into_any_element()
}

pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<&'static [u8]>,
    trailing_icon: Option<&'static [u8]>,
    active: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    pill_button_disabled(id, label, leading_icon, trailing_icon, active, false, palette)
}

pub fn pill_button_disabled(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<&'static [u8]>,
    trailing_icon: Option<&'static [u8]>,
    active: bool,
    disabled: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let bg = if active && !disabled {
        palette.accent_soft
    } else {
        palette.pill_bg
    };
    let border = if active && !disabled {
        palette.accent
    } else {
        palette.border
    };
    let fg = if disabled {
        palette.text_muted
    } else if active {
        if palette.is_dark {
            gpui::rgb(0xC4B5FD)
        } else {
            palette.accent
        }
    } else {
        palette.text_primary
    };
    let hover_bg: gpui::Hsla = if active && !disabled {
        crate::theme::with_alpha(palette.accent, if palette.is_dark { 0.34 } else { 0.22 })
    } else {
        palette.pill_hover.into()
    };
    let active_bg = palette.pill_active;
    let trailing_fg = if disabled {
        palette.text_muted
    } else if active {
        fg
    } else {
        palette.text_secondary
    };

    let mut el = div()
        .id(id.into())
        .h(px(30.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.5))
        .text_color(fg);

    if disabled {
        el = el.opacity(0.38).cursor_default();
    } else {
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(active_bg).pt(px(1.0)));
    }

    if let Some(ic) = leading_icon {
        el = el.child(svg_icon(ic, 15.0, fg));
    }
    el = el.child(
        div()
            .min_w_0()
            .truncate()
            .whitespace_nowrap()
            .child(label.into()),
    );
    if let Some(ic) = trailing_icon {
        el = el.child(svg_icon(ic, 12.0, trailing_fg));
    }
    el
}

/// Solid high-contrast danger CTA button for destructive confirmation dialogs.
pub fn danger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let white = gpui::rgb(0xFFFFFF);
    let bg = if palette.is_dark {
        gpui::rgb(0xD9383A)
    } else {
        gpui::rgb(0xDC2626)
    };
    let hover_bg = if palette.is_dark {
        gpui::rgb(0xEF4444)
    } else {
        gpui::rgb(0xB91C1C)
    };
    div()
        .id(id.into())
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .bg(bg)
        .text_size(px(12.5))
        .text_color(white)
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.9).pt(px(1.0)))
        .child(label.into())
}

/// Solid high-contrast accent CTA button for modal primary confirmation actions.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<&'static [u8]>,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let white = gpui::rgb(0xFFFFFF);
    let hover_bg = if palette.is_dark {
        gpui::rgb(0x9E8CFC)
    } else {
        gpui::rgb(0x5245D8)
    };
    let mut el = div()
        .id(id.into())
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .bg(palette.accent)
        .text_size(px(12.5))
        .text_color(white)
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.9).pt(px(1.0)));

    if let Some(ic) = leading_icon {
        el = el.child(svg_icon(ic, 15.0, white));
    }
    el = el.child(label.into());
    el
}

/// Sleek Fluent tab trigger for Settings navigation (paired with the spring-gliding
/// active underline indicator so switching tabs never hard-cuts borders).
pub fn tab_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let fg = if active {
        if palette.is_dark {
            gpui::rgb(0xC4B5FD)
        } else {
            palette.accent
        }
    } else {
        palette.text_secondary
    };
    let hover_fg = palette.text_primary;
    let hover_bg = palette.pill_hover;
    div()
        .id(id.into())
        .flex_shrink_0()
        .h(px(34.0))
        .px(px(12.0))
        .rounded_t(px(6.0))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .cursor_pointer()
        .text_size(px(13.0))
        .font_weight(if active {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(fg)
        .hover(move |s| s.text_color(hover_fg).bg(hover_bg))
        .active(|s| s.opacity(0.85))
        .child(label.into())
}

pub fn menu_item_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: bool,
    has_submenu: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    menu_item_row_colored(id, label, shortcut, checked, has_submenu, palette.text_primary, palette)
}

pub fn menu_item_row_danger(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let red = if palette.is_dark {
        gpui::rgb(0xFF6B6B)
    } else {
        gpui::rgb(0xDC2626)
    };
    menu_item_row_colored(id, label, shortcut, false, false, red, palette)
}

fn menu_item_row_colored(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: bool,
    has_submenu: bool,
    text_color: Rgba,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let hover_bg = palette.pill_hover;
    let active_bg = palette.pill_active;
    let text_secondary = palette.text_secondary;
    let accent = palette.accent;

    let mut row = div()
        .id(id.into())
        .w_full()
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .overflow_hidden()
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(text_color)
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg));

    let mut left = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap();
    if checked {
        left = left.child(svg_icon(crate::icons::ICON_CHECK, 13.0, accent));
    } else {
        left = left.child(div().w(px(13.0)).flex_shrink_0());
    }
    left = left.child(div().min_w_0().truncate().child(label.into()));
    row = row.child(left);

    let mut right = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .whitespace_nowrap();
    if let Some(sc) = shortcut {
        right = right.child(div().text_size(px(11.0)).text_color(text_secondary).child(sc));
    }
    if has_submenu {
        right = right.child(svg_icon(crate::icons::ICON_CHEVRON_RIGHT, 13.0, text_secondary));
    }
    row = row.child(right);
    row
}

pub fn menu_divider(palette: &ThemePalette) -> AnyElement {
    div()
        .w_full()
        .h(px(1.0))
        .my(px(4.0))
        .bg(palette.border_subtle)
        .into_any_element()
}
