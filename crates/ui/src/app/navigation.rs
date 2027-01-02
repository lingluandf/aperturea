//! Keep UI work after a selection change separate from ViewerState's index and layer rules.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::Context;
use lumaview_core::scanner::ActiveLayer;
use lumaview_core::state::{CompareModeState, ComparePane, ViewerState};

use super::LumaViewApp;

impl LumaViewApp {
    pub fn navigate_to(&mut self, index: usize, animate_slide: bool, cx: &mut Context<Self>) {
        let previous = self.state.generation;
        if self.state.navigate_to(index, self.config.sticky_true_raw) != previous {
            self.finish_navigation(animate_slide, cx);
        }
    }

    pub fn step_image(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self
            .state
            .step(delta, self.config.sticky_true_raw)
            .is_some()
        {
            self.finish_navigation(true, cx);
        }
    }

    fn finish_navigation(&mut self, _animate_slide: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let rapid_scrub = self
            .last_nav_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(120));
        self.last_nav_at = Some(now);

        // Strict 0ms hard-cut photo switching: zero fade dip, zero horizontal slide!
        self.double_click_tracker.reset();
        self.toast.dismiss();
        self.begin_display_request();
        // Reset zoom/pan AFTER clearing old photo (compare mode shares zoom & re-clamps on decode).
        if self.state.compare.is_none() {
            self.reset_zoom_pan_instant();
        }

        let is_video = self.current_video_path().is_some();
        if let Some(path) = self.current_video_path() {
            self.video_player.open(path);
            self.last_video_activity_at = Instant::now();
            self.video_hud_presence.open();
            // Avoid 3-tier bottom pileup: gracefully yield filmstrip while watching video,
            // remembering user's preference so returning to a photo restores it cleanly.
            if self.filmstrip_presence.is_open() {
                self.video_auto_hid_filmstrip = true;
                self.filmstrip_presence.close();
            }
        } else if self.video_auto_hid_filmstrip {
            self.video_auto_hid_filmstrip = false;
            if self.config.show_filmstrip {
                self.filmstrip_presence.open();
            }
        }
        let _ = is_video;

        self.center_filmstrip_on_active(false);
        self.cache.update_navigation_with_mode(
            self.state.current_index,
            self.state.last_direction,
            &self.state.entries,
            self.state.generation,
            self.display_max_edge(),
            self.state.active_layer == ActiveLayer::RawTrueSensor,
            rapid_scrub,
        );
        self.prefetch_deferred_gen = rapid_scrub.then_some(self.state.generation);
        self.request_missing_left();
        // Immediately consume any synchronous L2 RAM hit or attach THIS photo's thumbnail
        // on Frame 0 so rapid flipping never flashes a black frame or old photo.
        self.sync_active_frame_or_preview(cx);
        cx.notify();
    }

    fn begin_display_request(&mut self) {
        self.video_player.close();
        self.video_hud_presence.snap(false);
        self.video_hud_hovered = false;
        self.release_detail();
        self.pending_full_adjustment = None;
        self.adjust_slider_dragging = None;
        self.curve_point_dragging = None;
        self.adjust_drag_proxy = None;
        self.adjust_preview_in_flight = false;
        self.adjust_preview_started_at = None;
        self.adjust_preview_dirty = None;
        self.last_drag_hist_at = None;
        self.preview_perf_stats.reset_session();
        self.full_res_debounce_at = None;
        self.live_histogram = None;
        self.film_semantic_masks = None;
        self.master_film_presets.clear();
        self.master_film_thumbnails = None;
        self.film_analysis_in_flight = false;
        self.film_thumbnails = None;
        self.cancel_preview_denoise();
        self.denoised_preview_cache = None;
        self.retinex_on_demand_in_flight = false;
        self.retinex_status = None;
        self.adjustment.set_semantic_masks(None);
        self.last_decode_error = None;
        self.reset_loading_preview();
        // Keep only the transition texture. The old file must no longer be
        // available for copy/save while the selected image is decoding.
        let old = self.current_photo.take();
        self.retire_photo(old);
        self.pending_nav_since = Some(Instant::now());
        let entry = self.state.entries[self.state.current_index].clone();
        // Attach the current entry's cached thumbnail before releasing navigation to the
        // decoder. The previous photo is never used as a loading surface.
        let _ = self.try_attach_loading_preview();
        self.prewarm_standalone_raw_drag_export(&entry);
        let path = entry.path_for_layer(self.state.active_layer).to_path_buf();
        if entry.is_video() {
            if self.adjust_presence.is_open() {
                self.adjust_presence.close();
            }
            self.adjustment.set_open(false);
            self.adjustment
                .sync_for_photo(lumaview_adjust::AdjustmentParams::default());
        } else {
            let version = entry.version_for_layer(self.state.active_layer);
            let persisted = self
                .cache
                .get_adjustment_params(&path, version.size_bytes, version.mtime_secs)
                .ok()
                .flatten()
                .unwrap_or_default();
            self.adjustment.sync_for_photo(persisted);
        }
        self.state.transform = self
            .per_photo_transforms
            .get(&path)
            .copied()
            .unwrap_or_default();
        self.current_metadata = self.cache.get_metadata(&path);
    }

    pub(super) fn clear_navigation(&mut self) {
        self.video_player.close();
        self.video_hud_presence.snap(false);
        self.video_hud_hovered = false;
        self.clear_compare();
        let old = self.current_photo.take();
        self.retire_photo(old);
        self.state = ViewerState {
            generation: self.state.generation + 1,
            ..ViewerState::default()
        };
        self.reset_loading_preview();
        self.pending_nav_since = None;
        self.last_decode_error = None;
        self.release_detail();
        self.current_metadata = None;
        self.live_histogram = None;
        self.film_semantic_masks = None;
        self.master_film_presets.clear();
        self.master_film_thumbnails = None;
        self.film_analysis_in_flight = false;
        self.film_thumbnails = None;
        self.cancel_preview_denoise();
        self.denoised_preview_cache = None;
        self.retinex_on_demand_in_flight = false;
        self.retinex_status = None;
        self.adjustment.set_semantic_masks(None);
        self.adjust_drag_proxy = None;
        self.full_res_debounce_at = None;
    }

    pub fn cycle_active_layer(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.state.current_entry().cloned() else {
            return;
        };
        let next_layer = entry.cycle_layer(self.state.active_layer);
        if next_layer == self.state.active_layer {
            self.show_toast("当前文件无其他可切换图层", None, cx);
            return;
        }
        self.state.active_layer = next_layer;
        self.state.generation += 1;
        self.begin_display_request();
        let path = entry.path_for_layer(next_layer).to_path_buf();
        let true_raw = next_layer == ActiveLayer::RawTrueSensor;
        let version = entry.version_for_layer(next_layer);
        self.cache.request_layer(
            self.state.current_index,
            self.state.generation,
            path,
            version.mtime_secs,
            version.size_bytes,
            self.display_max_edge(),
            true_raw,
        );
        self.request_missing_left();
        self.sync_active_frame_or_preview(cx);
        let msg = match next_layer {
            ActiveLayer::CompanionJpg => "已切换至：机内 JPG 成品",
            ActiveLayer::RawEmbeddedPreview => "已切换至：RAW 内嵌高清预览",
            ActiveLayer::RawTrueSensor => "正在解包：真 RAW 传感器像素...",
            ActiveLayer::StandaloneRaster => "常规图像",
        };
        self.show_toast(msg, Some(self.palette().accent), cx);
    }

    pub(crate) fn clear_compare(&mut self) {
        self.state.compare = None;
        let old = self.compare_left_photo.take();
        self.retire_photo(old);
        self.compare_left_metadata = None;
    }

    pub(super) fn compare_left_path(&self) -> Option<&Path> {
        let index = self.state.compare?.left_index;
        Some(
            self.state
                .entries
                .get(index)?
                .path_for_layer(self.compare_left_layer),
        )
    }

    // A new navigation invalidates older display requests for both panes.
    pub(super) fn request_missing_left(&mut self) {
        let Some(cmp) = self.state.compare else {
            return;
        };
        if self.compare_left_photo.is_some() {
            return;
        }
        let entry = &self.state.entries[cmp.left_index];
        let path = entry.path_for_layer(self.compare_left_layer).to_path_buf();
        self.compare_left_metadata = self.cache.get_metadata(&path);
        let version = entry.version_for_layer(self.compare_left_layer);
        self.cache.request_layer(
            cmp.left_index,
            self.state.generation,
            path,
            version.mtime_secs,
            version.size_bytes,
            self.display_max_edge(),
            self.compare_left_layer == ActiveLayer::RawTrueSensor,
        );
    }

    pub fn toggle_compare_2up(&mut self, cx: &mut Context<Self>) {
        if self.state.entries.len() < 2 {
            self.show_toast("至少需要 2 张照片才能开启双图对比", None, cx);
            return;
        }
        if self.state.compare.is_some() {
            self.clear_compare();
            self.show_toast("已退出 2-Up 双图对比", None, cx);
        } else {
            let cmp = CompareModeState::enter(self.state.current_index, self.state.entries.len());
            self.compare_left_layer = self.state.active_layer;
            if self.current_display_ready() {
                self.compare_left_photo = self.current_photo.take();
                self.compare_left_metadata = self.current_metadata.take();
            }
            self.state.compare = Some(cmp);
            self.navigate_to(cmp.right_index, false, cx);
            self.show_toast(
                "2-Up 双图对比：左侧已钉选，按 ← / → 切换右侧候选图",
                Some(self.palette().accent),
                cx,
            );
        }
    }

    pub fn swap_compare_panes(&mut self, cx: &mut Context<Self>) {
        if !self.current_display_ready() || self.compare_left_photo.is_none() {
            return;
        }
        let Some(cmp) = &mut self.state.compare else {
            return;
        };
        cmp.swap_panes();
        std::mem::swap(&mut self.compare_left_photo, &mut self.current_photo);
        std::mem::swap(&mut self.compare_left_metadata, &mut self.current_metadata);
        std::mem::swap(&mut self.compare_left_layer, &mut self.state.active_layer);
        self.state.current_index = cmp.right_index;
        // The pinned frame is already decoded. Bind it to the new active selection.
        self.state.generation += 1;
        if let Some(photo) = &mut self.current_photo {
            photo.generation = self.state.generation;
            self.state.transform = photo.transform;
        }
        self.center_filmstrip_on_active(false);
        self.show_toast("已交换左右对比照片", None, cx);
    }

    /// Retries decoding or reopening the currently active photo or video after a failure.
    pub fn retry_current_media(&mut self, cx: &mut Context<Self>) {
        if self.state.entries.is_empty() {
            return;
        }
        let idx = self.state.current_index.min(self.state.entries.len() - 1);
        self.last_decode_error = None;
        self.state.generation += 1;
        self.begin_display_request();
        if let Some(path) = self.current_video_path() {
            self.video_player.open(path);
            self.last_video_activity_at = Instant::now();
            self.video_hud_presence.open();
        } else if let Some(entry) = self.state.entries.get(idx).cloned() {
            let path = entry.path_for_layer(self.state.active_layer).to_path_buf();
            let version = entry.version_for_layer(self.state.active_layer);
            self.cache.request_layer(
                idx,
                self.state.generation,
                path,
                version.mtime_secs,
                version.size_bytes,
                self.display_max_edge(),
                self.state.active_layer == ActiveLayer::RawTrueSensor,
            );
            self.sync_active_frame_or_preview(cx);
        }
        cx.notify();
    }

    fn current_display_ready(&self) -> bool {
        display_ready(
            &self.state,
            self.current_photo
                .as_ref()
                .map(|photo| (photo.path.as_path(), photo.generation)),
            self.pending_nav_since.is_some(),
            self.last_decode_error.is_some(),
        )
    }

    pub(super) fn visible_delete_layer(&self) -> Option<ActiveLayer> {
        if !self.current_display_ready() {
            return None;
        }
        if self
            .state
            .compare
            .is_some_and(|cmp| cmp.focused == ComparePane::Left)
        {
            let photo = self.compare_left_photo.as_ref()?;
            return (self.compare_left_path()? == photo.path).then_some(self.compare_left_layer);
        }
        Some(self.state.active_layer)
    }
}

fn display_ready(
    state: &ViewerState,
    displayed: Option<(&Path, u64)>,
    pending: bool,
    failed: bool,
) -> bool {
    !pending
        && !failed
        && state
            .compare
            .is_none_or(|cmp| cmp.right_index == state.current_index)
        && displayed.is_some_and(|(path, generation)| {
            generation == state.generation && state.current_path() == Some(path)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_core::scanner::{SortKey, SortOrder, scan_directory};

    #[test]
    fn delete_guard_rejects_stale_pending_failed_and_wrong_layer_frames() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = dir.path().join("a.jpg");
        let raw = dir.path().join("a.nef");
        let next = dir.path().join("b.png");
        for path in [&jpg, &raw, &next] {
            std::fs::write(path, b"stub").unwrap();
        }
        let mut state = ViewerState {
            entries: scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap(),
            ..ViewerState::default()
        };
        let first = state.navigate_to(0, false);
        let shown = Some((jpg.as_path(), first));
        assert!(display_ready(&state, shown, false, false));
        assert!(!display_ready(&state, None, false, false));
        assert!(!display_ready(&state, shown, true, false));
        assert!(!display_ready(&state, shown, false, true));
        let second = state.navigate_to(1, false);
        assert!(!display_ready(&state, shown, true, false));
        assert!(!display_ready(&state, Some((&jpg, second)), false, false));
        let third = state.navigate_to(0, false);
        assert!(!display_ready(&state, shown, false, false));
        assert!(!display_ready(&state, Some((&raw, third)), false, false));
        assert!(display_ready(&state, Some((&jpg, third)), false, false));
        state.compare = Some(CompareModeState::enter(0, 2));
        assert!(!display_ready(&state, Some((&jpg, third)), false, false));
    }
}
