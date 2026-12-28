//! Animated Keyboard Shortcuts Quick-Reference Modal (`F1` / `?`).

use gpui::prelude::*;
use gpui::{Context, MouseButton, div, px};
use lumaview_core::shortcuts::{ShortcutBinding, default_bindings};

use crate::app::LumaViewApp;
use crate::components::button::icon_button;
use crate::icons;
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_shortcuts_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.shortcuts_presence.progress();
        let slide_y = (1.0 - p) * 14.0;

        let bindings = default_bindings();
        let split_at = bindings.len().div_ceil(2);
        let (left_col, right_col) = bindings.split_at(split_at);

        let render_row = |binding: &ShortcutBinding| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .py(px(5.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(palette.text_primary)
                        .child(binding.label),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(palette.surface_elevated)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(binding.keys),
                )
        };

        div()
            .id("shortcuts-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.shortcuts_presence.close();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("shortcuts-modal-card")
                    .w(px(680.0))
                    .mt(px(slide_y))
                    .p(px(22.0))
                    .rounded(px(14.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .text_color(palette.text_primary)
                                            .child("快捷键速查"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(palette.text_secondary)
                                            .child("按 F1、? 或 Esc 关闭"),
                                    ),
                            )
                            .child(
                                icon_button(
                                    "btn-x-shortcuts",
                                    icons::ICON_WIN_CLOSE,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.shortcuts_presence.close();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(24.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .children(left_col.iter().map(render_row)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .children(right_col.iter().map(render_row)),
                            ),
                    ),
            )
    }
}
