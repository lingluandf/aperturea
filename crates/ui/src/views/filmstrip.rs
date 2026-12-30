//! Centered 84px floating thumbnail filmstrip dock matching the reference screenshot,
//! with 2px #4C8DFF active border, spring lift, format badges, and direct drag-out copy.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AppContext, Context, MouseButton, MouseDownEvent, ObjectFit, div, img, px};

use crate::app::{LumaViewApp, format_short_duration, frame_to_render_image};
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_filmstrip(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.filmstrip_presence.progress();
        let height = 88.0 * p;
        let slide_y = (1.0 - p) * 24.0;

        let total = self.state.entries.len();
        let current = self.state.current_index;
        // Show centered window of up to 11 thumbnails around current index (like reference screenshot)
        let window_half = 5usize;
        let start = current.saturating_sub(window_half);
        let end = (start + window_half * 2 + 1).min(total);
        let start = end.saturating_sub(window_half * 2 + 1);

        let mut row = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .pt(px(slide_y))
            .opacity(p);

        for idx in start..end {
            let entry = &self.state.entries[idx];
            let primary = entry.primary_path().to_path_buf();
            let is_active = idx == current;
            let is_pinned_left = self
                .state
                .compare
                .is_some_and(|c| c.left_index == idx);
            // Restore visible textures from RAM even when the atlas was cleared.
            let thumb_img = self.thumb_images.get(&primary).cloned().or_else(|| {
                let frame = self.cache.get_thumbnail(&primary)?;
                let image = frame_to_render_image(&frame);
                let old = self.thumb_images.insert(primary.clone(), Arc::clone(&image));
                self.retired_images.retire_opt(old);
                Some(image)
            });
            let badge = if entry.is_paired() {
                "R+J".to_owned()
            } else if entry.has_raw() {
                entry.primary_ext_label.clone()
            } else if entry.is_video() {
                if let Some(probe) = lumaview_media::get_cached_probe(&primary) {
                    probe
                        .duration_ms
                        .map(format_short_duration)
                        .unwrap_or_else(|| entry.primary_ext_label.clone())
                } else {
                    if self.video_probes_in_flight.insert(primary.clone()) {
                        let probe_path = primary.clone();
                        let job = cx.background_spawn(async move {
                            let _ = lumaview_media::probe_cached(&probe_path);
                            probe_path
                        });
                        cx.spawn(async move |this, cx| {
                            let finished = job.await;
                            let _ = this.update(cx, |app, cx| {
                                app.video_probes_in_flight.remove(&finished);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    entry.primary_ext_label.clone()
                }
            } else {
                String::new()
            };

            let w = if is_active { 96.0 } else { 90.0 };
            let h = if is_active { 70.0 } else { 66.0 };
            let border_w = if is_active || is_pinned_left {
                2.0
            } else {
                1.0
            };
            let border_color = if is_active {
                palette.accent
            } else if is_pinned_left {
                gpui::rgb(0x2EBD59)
            } else {
                palette.border_subtle
            };

            let entry_for_drag = entry.clone();
            let mut tile = div()
                .id(("filmstrip-item", idx))
                .relative()
                .w(px(w))
                .h(px(h))
                .rounded(px(6.0))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(palette.surface)
                .border(px(border_w))
                .border_color(border_color)
                .opacity(if is_active { 1.0 } else { 0.78 })
                .hover({
                    let accent = palette.accent;
                    move |s| s.opacity(1.0).border_color(with_alpha(accent, 0.75))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _window, _cx| {
                        this.pending_drag_out = Some((
                            entry_for_drag.clone(),
                            (f32::from(ev.position.x), f32::from(ev.position.y)),
                        ));
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pending_drag_out = None;
                    if idx != this.state.current_index {
                        this.navigate_to(idx, true, cx);
                    }
                }));

            if let Some(t_img) = thumb_img {
                let inner_w = (w - border_w * 2.0).max(8.0);
                let inner_h = (h - border_w * 2.0).max(8.0);
                let size = t_img.size(0);
                let fw = size.width.0.max(1) as f32;
                let fh = size.height.0.max(1) as f32;
                let scale = (inner_w / fw).min(inner_h / fh);
                let (draw_w, draw_h) = ((fw * scale).max(1.0), (fh * scale).max(1.0));
                tile = tile.child(
                    img(Arc::clone(&t_img))
                        .w(px(draw_w))
                        .h(px(draw_h))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Fill),
                );
            } else {
                tile = tile.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(palette.text_muted)
                        .child(entry.primary_ext_label.clone()),
                );
            }

            if !badge.is_empty() {
                tile = tile.child(
                    div()
                        .absolute()
                        .right(px(5.0))
                        .bottom(px(5.0))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.badge_bg)
                        .text_size(px(9.5))
                        .line_height(px(12.0))
                        .text_color(palette.badge_text)
                        .child(badge),
                );
            }

            row = row.child(tile);
        }

        div()
            .id("filmstrip-dock")
            .h(px(height))
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .px(px(16.0))
            .bg(palette.chrome_bg)
            .child(row)
    }
}
