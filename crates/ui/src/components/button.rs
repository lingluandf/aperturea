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

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let bg = if active {
        palette.accent_soft
    } else {
        gpui::rgba(0x00000000)
    };
    let fg = if active {
        palette.accent
    } else {
        palette.text_primary
    };
    let hover_bg = if active {
        palette.accent_soft
    } else {
        palette.pill_hover
    };
    div()
        .id(id.into())
        .w(px(34.0))
        .h(px(30.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(bg)
        .border_1()
        .border_color(if active {
            palette.accent
        } else {
            gpui::rgba(0x00000000)
        })
        .hover(move |s| s.bg(hover_bg))
        .active({
            let active_bg = palette.pill_active;
            move |s| s.bg(active_bg).pt(px(1.0))
        })
        .child(svg_icon(icon, 16.0, fg))
}

pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<&'static [u8]>,
    trailing_icon: Option<&'static [u8]>,
    active: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let bg = if active {
        palette.accent_soft
    } else {
        palette.pill_bg
    };
    let border = if active {
        palette.accent
    } else {
        palette.border
    };
    let fg = if active {
        palette.accent
    } else {
        palette.text_primary
    };
    let hover_bg = palette.pill_hover;
    let active_bg = palette.pill_active;

    let mut el = div()
        .id(id.into())
        .h(px(30.0))
        .px(px(11.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.5))
        .text_color(fg)
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg).pt(px(1.0)));

    if let Some(ic) = leading_icon {
        el = el.child(svg_icon(ic, 14.5, fg));
    }
    el = el.child(label.into());
    if let Some(ic) = trailing_icon {
        el = el.child(svg_icon(ic, 12.0, palette.text_secondary));
    }
    el
}

pub fn menu_item_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: bool,
    has_submenu: bool,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let hover_bg = palette.pill_hover;
    let active_bg = palette.pill_active;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;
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
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(text_primary)
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg));

    let mut left = div().flex().items_center().gap(px(8.0));
    if checked {
        left = left.child(svg_icon(crate::icons::ICON_CHECK, 13.0, accent));
    } else {
        left = left.child(div().w(px(13.0)));
    }
    left = left.child(label.into());
    row = row.child(left);

    let mut right = div().flex().items_center().gap(px(6.0));
    if let Some(sc) = shortcut {
        right = right.child(div().text_size(px(11.0)).text_color(text_muted).child(sc));
    }
    if has_submenu {
        right = right.child(svg_icon(crate::icons::ICON_CHEVRON_RIGHT, 12.0, text_muted));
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
