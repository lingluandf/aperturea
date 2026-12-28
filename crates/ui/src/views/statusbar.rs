//! 44px bottom status & zoom bar faithfully matching the reference screenshot:
//! filmstrip/slideshow toggles, format/dimensions/size/EXIF telemetry, Info & Smart Inspector,
//! Fit/1:1, animated zoom dropdown, interactive glowing blue zoom slider, and fullscreen toggle.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, canvas, div, px};

use crate::app::{ActiveMenu, LumaViewApp, format_file_size};
use crate::components::button::{icon_button, pill_button, svg_icon};
use crate::icons;
use crate::interaction::{slider_x_to_zoom, zoom_to_slider_t};
use crate::theme::ThemePalette;

impl LumaViewApp {
    pub(crate) fn render_statusbar(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let layer_info = self.active_layer_display_info();
        let format_label = layer_info
            .as_ref()
            .map(|(_, ext, _)| ext.clone())
            .unwrap_or_else(|| "—".into());
        let dims_label = self
            .current_photo
            .as_ref()
            .map(|p| format!("{} x {}", p.display_frame.orig_width, p.display_frame.orig_height))
            .unwrap_or_else(|| "—".into());
        let size_label = layer_info
            .as_ref()
            .map(|(_, _, sz)| format_file_size(*sz))
            .unwrap_or_else(|| "—".into());
        let exif_compact = self
            .current_metadata
            .as_ref()
            .map(|a| a.metadata.compact_telemetry())
            .unwrap_or_default();

        let zoom_pct = (self.effective_zoom() * 100.0).round() as u32;
        // Map zoom 5%..400% onto 0.0..1.0 logarithmic slider track
        let slider_t = zoom_to_slider_t(self.effective_zoom());
        let track_w = 112.0f32;
        let thumb_x = slider_t * (track_w - 14.0);
        let bounds_sink = Arc::clone(&self.slider_track_bounds);

        // Left telemetry group (flex_1 so center_group sits at exact horizontal midpoint W/2)
        let left_group = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_start()
            .gap(px(8.0))
            .pl(px(10.0))
            .child(
                icon_button(
                    "btn-toggle-filmstrip",
                    icons::ICON_FILMSTRIP,
                    self.filmstrip_presence.is_open(),
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.filmstrip_presence.toggle();
                    this.config.show_filmstrip = this.filmstrip_presence.is_open();
                    this.persist_config();
                    cx.notify();
                })),
            )
            .child(
                icon_button(
                    "btn-toggle-slideshow",
                    icons::ICON_SLIDESHOW,
                    self.slideshow_running,
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.slideshow_running = !this.slideshow_running;
                    this.last_slideshow_tick = std::time::Instant::now();
                    this.show_toast(
                        if this.slideshow_running {
                            "幻灯片播放：已开始"
                        } else {
                            "幻灯片播放：已暂停"
                        },
                        None,
                        cx,
                    );
                })),
            )
            .child(
                div()
                    .ml(px(6.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(format_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .ml(px(8.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(svg_icon(icons::ICON_IMAGE_DIM, 13.5, palette.text_muted))
                    .child(dims_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .ml(px(8.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(svg_icon(icons::ICON_DISK, 13.5, palette.text_muted))
                    .child(size_label),
            )
            .when(!exif_compact.is_empty(), |el| {
                el.child(
                    div()
                        .ml(px(10.0))
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(exif_compact),
                )
            });

        // Center Info (ⓘ) & Smart Focus/Compare Inspector (⛶) mathematically centered at W/2
        let center_group = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .child(
                icon_button(
                    "btn-info-drawer",
                    icons::ICON_INFO,
                    self.inspector_presence.is_open(),
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.inspector_presence.toggle();
                    cx.notify();
                })),
            )
            .child(
                icon_button(
                    "btn-smart-tools",
                    icons::ICON_SMART_FOCUS,
                    self.focus_peaking
                        || self.clipping_warning
                        || self.state.compare.is_some()
                        || (self.active_menu == ActiveMenu::SmartToolsPopover
                            && self.menu_presence.is_open()),
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_menu(ActiveMenu::SmartToolsPopover, cx);
                })),
            );

        // Right Zoom & Fullscreen group matching screenshot bottom-right (flex_1 balances left_group)
        let right_group = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(6.0))
            .pr(px(10.0))
            .child(
                icon_button("btn-fit-actual", icons::ICON_FIT, !self.zoom_fit_mode, palette)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.zoom_fit_mode {
                            this.zoom_to_actual(cx);
                        } else {
                            this.zoom_to_fit(cx);
                        }
                    })),
            )
            // [15% ⌄] zoom dropdown pill
            .child(
                pill_button(
                    "btn-zoom-dropdown",
                    format!("{zoom_pct}%"),
                    None,
                    Some(icons::ICON_CHEVRON_DOWN),
                    self.active_menu == ActiveMenu::ZoomMenu && self.menu_presence.is_open(),
                    palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_menu(ActiveMenu::ZoomMenu, cx);
                })),
            )
            .child(
                icon_button("btn-zoom-out", icons::ICON_ZOOM_OUT, false, palette).on_click(
                    cx.listener(|this, _, _, cx| {
                        let z = this.effective_zoom() / 1.25;
                        this.set_zoom_target(z, cx);
                    }),
                ),
            )
            // Custom interactive glowing-blue Fluent zoom slider with dynamically painted bounds
            .child(
                div()
                    .id("zoom-slider-track")
                    .w(px(track_w))
                    .h(px(24.0))
                    .relative()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                            this.slider_dragging = true;
                            let (left, width) = *this.slider_track_bounds.lock();
                            let target = slider_x_to_zoom(f32::from(ev.position.x), left, width);
                            this.set_zoom_target(target, cx);
                        }),
                    )
                    // Dynamic painted bounds probe so click/drag math is pixel-accurate at any DPI/width
                    .child(
                        canvas(
                            move |bounds, _window, _cx| {
                                *bounds_sink.lock() = (
                                    f32::from(bounds.origin.x),
                                    f32::from(bounds.size.width).max(1.0),
                                );
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Base track
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded_full()
                            .bg(palette.slider_track),
                    )
                    // Active accent fill
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .w(px(thumb_x + 7.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(palette.accent),
                    )
                    // Glowing blue thumb circle matching reference screenshot
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb_x))
                            .size(px(14.0))
                            .rounded_full()
                            .bg(palette.accent)
                            .border_2()
                            .border_color(palette.accent_glow),
                    ),
            )
            .child(
                icon_button("btn-zoom-in", icons::ICON_ZOOM_IN, false, palette).on_click(
                    cx.listener(|this, _, _, cx| {
                        let z = this.effective_zoom() * 1.25;
                        this.set_zoom_target(z, cx);
                    }),
                ),
            )
            .child(
                icon_button(
                    "btn-fullscreen",
                    icons::ICON_FULLSCREEN,
                    self.is_fullscreen,
                    palette,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.toggle_fullscreen();
                    this.is_fullscreen = !this.is_fullscreen;
                    cx.notify();
                })),
            );

        div()
            .id("statusbar")
            .h(px(44.0))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(palette.chrome_bg)
            .when(!palette.is_dark, |el| {
                el.border_t_1().border_color(palette.border_subtle)
            })
            .child(left_group)
            .child(center_group)
            .child(right_group)
    }
}
