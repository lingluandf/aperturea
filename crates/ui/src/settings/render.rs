//! Responsive Settings modal renderer:
//! - Wide windows (`modal_w >= 640px`): Left category sidebar with icons, live status hints,
//!   and continuously spring-gliding vertical violet indicator.
//! - Narrow windows (`modal_w < 640px`): Horizontally scrollable top tab bar with gliding underline.
//! - Both layouts share a fixed-height dual-layer directional cross-slide content viewport.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, FontWeight, MouseButton, canvas, div, px};

use crate::app::{ActiveTextInput, LumaViewApp};
use crate::components::button::{icon_button, svg_icon, tab_button};
use crate::icons;
use crate::motion::MotionToken;
use crate::settings::state::{SettingsLayoutMode, SettingsTab, tab_status_summary};
use crate::theme::{ThemePalette, tokens, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_settings_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.settings_presence.progress();
        let slide_y = (1.0 - p) * MotionToken::Modal.max_offset_px();
        let modal_w = (self.viewport_size.0 - 40.0).clamp(360.0, 760.0);
        let modal_h = (self.viewport_size.1 - 72.0).clamp(420.0, 660.0);
        let layout_mode = SettingsLayoutMode::for_modal_width(modal_w);
        let is_editing_input = self.active_text_input != ActiveTextInput::None;

        let active_tab = self.settings_tab;
        let animating_tabs = self.settings_tab_anim.is_animating();
        let prev_tab = self
            .settings_tab_anim
            .previous()
            .map(SettingsTab::from_index)
            .filter(|&prev| prev != active_tab && animating_tabs);

        let reg_count = self.assoc_statuses.iter().filter(|s| s.registered).count();

        // Stable fixed-height viewport hosting dual-layer cross-slide tab transition (zero text reflow!)
        let mut content_viewport = div()
            .id("settings-tab-viewport")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .relative()
            .overflow_hidden();

        if let Some(outgoing) = prev_tab {
            let out_dx = self.settings_tab_anim.outgoing_offset_px();
            let out_op = self.settings_tab_anim.outgoing_opacity();
            content_viewport = content_viewport.child(
                div()
                    .id("settings-tab-outgoing")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(out_dx))
                    .w_full()
                    .opacity(out_op)
                    .child(self.render_settings_tab_body(outgoing, palette, cx)),
            );
        }

        let in_dx = if animating_tabs {
            self.settings_tab_anim.incoming_offset_px()
        } else {
            0.0
        };
        let in_op = if animating_tabs {
            self.settings_tab_anim.incoming_opacity()
        } else {
            1.0
        };
        content_viewport = content_viewport.child(
            div()
                .id("settings-tab-incoming")
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(in_dx))
                .w_full()
                .opacity(in_op)
                .child(self.render_settings_tab_body(active_tab, palette, cx)),
        );

        let body_section = match layout_mode {
            SettingsLayoutMode::Sidebar => {
                // Wide layout: Left category rail (192px) with icon, title, live status & gliding vertical bar
                let ind_y = self.settings_tab_anim.indicator_pos() * 48.0 + 10.0;
                let active_text = if palette.is_dark {
                    gpui::rgb(0xC4B5FD)
                } else {
                    palette.accent
                };
                let hover_bg = palette.pill_hover;

                let sidebar = div()
                    .id("settings-sidebar-nav")
                    .w(px(192.0))
                    .flex_shrink_0()
                    .h_full()
                    .pr(px(10.0))
                    .border_r_1()
                    .border_color(palette.border_subtle)
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(SettingsTab::ALL.into_iter().map(|tab| {
                        let idx = tab.index();
                        let selected = active_tab == tab;
                        let summary =
                            tab_status_summary(tab, &self.config, self.safe_ram_cap_mb, reg_count);
                        div()
                            .id(("set-side-tab", idx))
                            .h(px(44.0))
                            .px(px(10.0))
                            .pl(px(12.0))
                            .rounded(px(tokens::RADIUS_CONTROL))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .bg(if selected {
                                gpui::Hsla::from(palette.accent_soft)
                            } else {
                                gpui::Hsla::transparent_black()
                            })
                            .hover(move |s| {
                                if selected {
                                    s
                                } else {
                                    s.bg(hover_bg)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_settings_tab(tab, cx);
                            }))
                            .child(svg_icon(
                                tab.icon(),
                                15.0,
                                if selected {
                                    active_text
                                } else {
                                    palette.text_secondary
                                },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(tokens::FONT_BODY))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if selected {
                                                active_text
                                            } else {
                                                palette.text_primary
                                            })
                                            .child(tab.title()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(palette.text_muted)
                                            .child(summary),
                                    ),
                            )
                    }))
                    .child(
                        div()
                            .id("settings-sidebar-indicator")
                            .absolute()
                            .left(px(2.0))
                            .top(px(ind_y))
                            .w(px(3.0))
                            .h(px(24.0))
                            .rounded_full()
                            .bg(palette.accent),
                    );

                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(sidebar)
                    .child(content_viewport)
            }
            SettingsLayoutMode::TopTabs => {
                // Narrow layout: Scrollable top horizontal tab bar with gliding underline indicator
                let bar_left_sink = Arc::clone(&self.settings_tab_bar_left);
                let tab_bounds_snapshot = *self.settings_tab_bounds.lock();
                let bar_origin_x = *self.settings_tab_bar_left.lock();
                let indicator_rect = self
                    .settings_tab_anim
                    .interpolate_indicator_rect(&tab_bounds_snapshot, bar_origin_x);

                let tab_bar = div()
                    .id("settings-tab-bar")
                    .flex_shrink_0()
                    .relative()
                    .w_full()
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .child(
                        canvas(
                            move |bounds, _window, _cx| {
                                *bar_left_sink.lock() = f32::from(bounds.origin.x);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .children(SettingsTab::ALL.into_iter().map(|tab| {
                        let idx = tab.index();
                        let bounds_sink = Arc::clone(&self.settings_tab_bounds);
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                canvas(
                                    move |bounds, _window, _cx| {
                                        bounds_sink.lock()[idx] = (
                                            f32::from(bounds.origin.x),
                                            f32::from(bounds.size.width),
                                        );
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .child(
                                tab_button(
                                    ("set-tab", idx),
                                    tab.title(),
                                    active_tab == tab,
                                    palette,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_settings_tab(tab, cx);
                                })),
                            )
                    }))
                    .when_some(indicator_rect, |bar, (ind_left, ind_w)| {
                        bar.child(
                            div()
                                .id("settings-tab-indicator")
                                .absolute()
                                .bottom_0()
                                .left(px(ind_left + 4.0))
                                .w(px((ind_w - 8.0).max(16.0)))
                                .h(px(2.5))
                                .rounded_full()
                                .bg(palette.accent),
                        )
                    });

                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(tab_bar)
                    .child(content_viewport)
            }
        };

        let nav_hint = match layout_mode {
            SettingsLayoutMode::Sidebar => "↑/↓ 或 ←/→ 切换分类 · Esc 关闭",
            SettingsLayoutMode::TopTabs => "←/→ 切换标签 · Esc 关闭",
        };

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_settings_modal(cx);
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("settings-modal-card")
                    .w(px(modal_w))
                    .h(px(modal_h))
                    .mt(px(slide_y))
                    .p(px(16.0))
                    .rounded(px(tokens::RADIUS_MODAL))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_shrink_0()
                            .pb(px(8.0))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(tokens::FONT_TITLE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text_primary)
                                            .child("Aperturea 偏好设置"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(tokens::FONT_CAPTION))
                                            .text_color(palette.text_secondary)
                                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                                    )
                                    .child({
                                        use crate::tasks::update_tasks::UpdateTaskState;
                                        let (label, checking, has_update) = match self.update_guard.state() {
                                            UpdateTaskState::Checking { .. } => ("检查中…".to_string(), true, false),
                                            UpdateTaskState::UpToDate => ("已是最新".to_string(), false, false),
                                            UpdateTaskState::Available { version } => {
                                                (format!("发现 {version}"), false, true)
                                            }
                                            _ => ("检查更新".to_string(), false, false),
                                        };
                                        let pill_hover = if has_update {
                                            with_alpha(palette.accent, 0.28)
                                        } else {
                                            palette.pill_hover.into()
                                        };
                                        div()
                                            .id("btn-settings-check-update")
                                            .ml(px(4.0))
                                            .px(px(8.0))
                                            .py(px(2.5))
                                            .rounded(px(5.0))
                                            .bg(if has_update {
                                                palette.accent_soft
                                            } else {
                                                palette.pill_bg
                                            })
                                            .border_1()
                                            .border_color(if has_update {
                                                palette.accent
                                            } else {
                                                palette.border_subtle
                                            })
                                            .text_size(px(11.0))
                                            .text_color(if has_update {
                                                palette.accent
                                            } else {
                                                palette.text_secondary
                                            })
                                            .when(checking, |el| el.opacity(0.6).cursor_default())
                                            .when(!checking, |el| {
                                                el.cursor_pointer()
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.trigger_manual_update_check(cx);
                                                    }))
                                            })
                                            .child(label)
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(is_editing_input, |row| {
                                        row.child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(px(5.0))
                                                .bg(palette.accent_soft)
                                                .text_size(px(10.5))
                                                .text_color(palette.accent)
                                                .child("编辑中 · Esc 退出输入"),
                                        )
                                    })
                                    .when(!is_editing_input, |row| {
                                        row.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(palette.text_muted)
                                                .child(nav_hint),
                                        )
                                    })
                                    .child(
                                        icon_button(
                                            "btn-x-settings",
                                            icons::ICON_WIN_CLOSE,
                                            false,
                                            palette,
                                        )
                                        .on_hover(cx.listener(|this, hovered, _, cx| {
                                            this.set_hover_tooltip(*hovered, "关闭偏好设置", Some("Esc"), cx);
                                        }))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_settings_modal(cx);
                                        })),
                                    ),
                            ),
                    )
                    .child(body_section),
            )
    }
}
