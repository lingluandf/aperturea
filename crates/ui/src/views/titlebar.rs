//! 48px unified custom frameless Fluent titlebar & toolbar faithfully matching the reference screenshot.

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, WindowControlArea, div, px};

use crate::app::{ActiveMenu, LumaViewApp};
use crate::components::button::{icon_button, pill_button, svg_icon};
use crate::icons;
use crate::theme::ThemePalette;

impl LumaViewApp {
    pub(crate) fn render_titlebar(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_photo = self.active_entry().is_some();
        let entry = self.active_entry().cloned();
        let title_text = self
            .active_layer_display_info()
            .map(|(name, _, _)| name)
            .unwrap_or_else(|| "LumaView — 拖入图片或按 Ctrl+O 打开".to_owned());
        let badge_text = entry.as_ref().map(|e| e.badge_label());
        let brand_dot = self.active_brand_dot();

        let left_cluster = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(10.0))
            // [编辑] primary Fluent pill matching screenshot top-left
            .child(
                pill_button(
                    "btn-edit-popover",
                    "编辑",
                    Some(icons::ICON_EDIT),
                    None,
                    self.active_menu == ActiveMenu::EditPopover && self.menu_presence.is_open(),
                    palette,
                )
                .when(!has_photo, |el| el.opacity(0.45))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.active_entry().is_some() {
                        this.open_menu(ActiveMenu::EditPopover, cx);
                    }
                })),
            )
            // Rotate 90° CW
            .child(
                icon_button("btn-rotate-cw", icons::ICON_ROTATE_CW, false, palette)
                    .when(!has_photo, |el| el.opacity(0.45))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                    })),
            )
            // Mirror Horizontal
            .child(
                icon_button(
                    "btn-flip-h",
                    icons::ICON_FLIP_H,
                    self.state.transform.flip_h,
                    palette,
                )
                .when(!has_photo, |el| el.opacity(0.45))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx);
                })),
            )
            // Flip Vertical
            .child(
                icon_button(
                    "btn-flip-v",
                    icons::ICON_FLIP_V,
                    self.state.transform.flip_v,
                    palette,
                )
                .when(!has_photo, |el| el.opacity(0.45))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx);
                })),
            )
            // Delete to Recycle Bin
            .child(
                icon_button("btn-trash", icons::ICON_TRASH, false, palette)
                    .when(!has_photo, |el| el.opacity(0.45))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.delete_current_to_trash(cx);
                    })),
            )
            // Quick Drag-Out Copy Handle (armed with >=8px drag threshold; click shows helpful hint)
            .child(
                icon_button("btn-drag-copy", icons::ICON_DRAG_COPY, false, palette)
                    .when(!has_photo, |el| el.opacity(0.45))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                            if let Some(entry) = this.active_entry().cloned() {
                                this.pending_drag_out = Some((
                                    entry,
                                    (f32::from(ev.position.x), f32::from(ev.position.y)),
                                ));
                            }
                        }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pending_drag_out = None;
                        if this.active_entry().is_some() {
                            this.show_toast("按住此图标或文件名并拖向任意文件夹即可复制文件", None, cx);
                        }
                    })),
            )
            // Overflow ••• Menu (with animated secondary submenus)
            .child(
                icon_button(
                    "btn-more-menu",
                    icons::ICON_MORE,
                    self.active_menu == ActiveMenu::MoreMenu && self.menu_presence.is_open(),
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_menu(ActiveMenu::MoreMenu, cx);
                })),
            );

        // Center draggable filename pill OUTSIDE WindowControlArea::Drag (armed with >=8px threshold)
        let mut center_pill = div()
            .id("title-filename-drag")
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .cursor_grab()
            .hover({
                let h = palette.pill_hover;
                move |s| s.bg(h)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    if let Some(entry) = this.active_entry().cloned() {
                        this.pending_drag_out = Some((
                            entry,
                            (f32::from(ev.position.x), f32::from(ev.position.y)),
                        ));
                    }
                }),
            );

        if let Some(dot) = brand_dot {
            center_pill = center_pill.child(div().size(px(7.0)).rounded_full().bg(dot));
        }
        center_pill = center_pill.child(
            div()
                .text_size(px(12.5))
                .text_color(palette.text_primary)
                .child(title_text),
        );
        if let Some(b) = badge_text {
            center_pill = center_pill.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.pill_bg)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(10.0))
                    .text_color(palette.text_secondary)
                    .child(b),
            );
        }

        let right_cluster = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            // [打开方式 ⌄] matching screenshot top-right
            .child(
                pill_button(
                    "btn-open-with",
                    "打开方式",
                    None,
                    Some(icons::ICON_CHEVRON_DOWN),
                    self.active_menu == ActiveMenu::OpenWithMenu && self.menu_presence.is_open(),
                    palette,
                )
                .when(!has_photo, |el| el.opacity(0.45))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.state.current_entry().is_some() {
                        this.open_menu(ActiveMenu::OpenWithMenu, cx);
                    } else {
                        this.open_file_picker(cx);
                    }
                })),
            )
            // Native-feel Windows caption controls (Min / Max / Close)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.0))
                    .ml(px(4.0))
                    .child(
                        div()
                            .id("win-min")
                            .window_control_area(WindowControlArea::Min)
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover({
                                let h = palette.pill_hover;
                                move |s| s.bg(h)
                            })
                            .on_click(|_, window, _| window.minimize_window())
                            .child(svg_icon(icons::ICON_WIN_MIN, 13.0, palette.text_primary)),
                    )
                    .child(
                        div()
                            .id("win-max")
                            .window_control_area(WindowControlArea::Max)
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover({
                                let h = palette.pill_hover;
                                move |s| s.bg(h)
                            })
                            .on_click(|_, window, _| window.zoom_window())
                            .child(svg_icon(icons::ICON_WIN_MAX, 12.0, palette.text_primary)),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(46.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover({
                                let danger = palette.danger_hover;
                                move |s| s.bg(danger)
                            })
                            .on_click(|_, window, _| window.remove_window())
                            .child(svg_icon(icons::ICON_WIN_CLOSE, 13.0, palette.text_primary)),
                    ),
            );

        div()
            .id("titlebar")
            .h(px(48.0))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(palette.chrome_bg)
            .when(!palette.is_dark, |el| {
                el.border_b_1().border_color(palette.border_subtle)
            })
            .child(left_cluster)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
                    .child(center_pill)
                    .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag)),
            )
            .child(right_cluster)
    }
}
