//! Asynchronous directory scanning with instant single-file seed decoding
//! so opening a photo inside a folder of thousands of images starts decoding immediately,
//! then seamlessly merges the full sorted album & prefetch window without flickering.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context};
use lumaview_codec::raster::probe_oriented_dimensions_batch;
use lumaview_core::gallery_layout::GalleryFilter;
use lumaview_core::scanner::{
    ActiveLayer, PhotoEntry, list_subdirectories, scan_directory, single_photo_entry,
};

use super::LumaViewApp;
use crate::ui_state::resolve_open_intent;
use crate::views::gallery::ViewMode;

#[derive(Default)]
pub(super) struct ScanState {
    request_id: u64,
    pub scanning: bool,
}

impl ScanState {
    fn next_request(&mut self) -> u64 {
        self.request_id = self.request_id.wrapping_add(1);
        self.scanning = true;
        self.request_id
    }

    fn is_current(&self, request_id: u64) -> bool {
        self.request_id == request_id
    }
}

fn resolve_scan_root(path: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    if path.is_dir() {
        Some((path.to_path_buf(), None))
    } else {
        let dir = path.parent()?.to_path_buf();
        Some((dir, Some(path.to_path_buf())))
    }
}

fn find_target_index(entries: &[PhotoEntry], target: Option<&Path>) -> usize {
    target
        .and_then(|t| entries.iter().position(|entry| entry.matches_path(t)))
        .unwrap_or(0)
}

fn target_layer_for_entry(entry: &PhotoEntry, sticky_true_raw: bool) -> ActiveLayer {
    if sticky_true_raw && entry.has_raw() {
        ActiveLayer::RawTrueSensor
    } else {
        entry.default_layer()
    }
}

fn can_merge_seeded_scan(
    seeded: bool,
    in_compare: bool,
    current_layer: ActiveLayer,
    current_path: Option<&Path>,
    target_entry: &PhotoEntry,
    sticky_true_raw: bool,
) -> bool {
    if !seeded || in_compare {
        return false;
    }
    let target_layer = target_layer_for_entry(target_entry, sticky_true_raw);
    current_layer == target_layer
        && current_path == Some(target_entry.path_for_layer(target_layer))
}

impl LumaViewApp {
    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some((dir, target_file)) = resolve_scan_root(path) else {
            self.show_toast("无法解析目标目录", None, cx);
            return;
        };

        self.config.record_recent_folder(&dir);
        self.persist_config();

        let opening_folder = target_file.is_none();
        let target_mode = resolve_open_intent(opening_folder, self.config.open_folder_in);
        if target_mode == ViewMode::Gallery {
            self.gallery.set_view_mode_instant(ViewMode::Gallery);
            self.gallery.filter = GalleryFilter::All;
            self.gallery.clear_selection();
            self.gallery.scroll_y.snap_to(0.0);
            self.gallery.scroll_velocity = 0.0;
            self.gallery.focus_filtered_idx = 0;
            self.gallery.return_highlight = None;
            self.clear_thumb_atlas();
            self.clear_gallery_thumbs();
            self.clear_navigation();
            self.rebuild_gallery_filtered_list();
            self.start_async_scan(dir, None, false, cx);
            return;
        }

        // Entering Viewer mode (single file OR folder when `OpenFolderMode::Viewer` is chosen)
        self.gallery.set_view_mode_instant(ViewMode::Viewer);
        if opening_folder {
            // Clear stale previous-folder photo/gallery immediately before scanning new dir
            self.clear_thumb_atlas();
            self.clear_gallery_thumbs();
            self.clear_navigation();
            self.rebuild_gallery_filtered_list();
        }

        // Speculatively seed the target photo with one stat() call so large directories
        // begin decoding and displaying the first frame immediately before enumeration finishes.
        let seeded = if let Some(file) = target_file.as_deref()
            && let Some(seed_entry) = single_photo_entry(file)
        {
            self.clear_thumb_atlas();
            self.clear_gallery_thumbs();
            self.clear_navigation();
            self.state.entries = vec![seed_entry];
            self.rebuild_gallery_filtered_list();
            self.navigate_to(0, false, cx);
            true
        } else {
            false
        };

        self.start_async_scan(dir, target_file, seeded, cx);

        // One-time gentle onboarding hint when launching straight into Viewer from Explorer
        if !opening_folder && !self.config.gallery_hint_shown && self.smoke_exit_ms.is_none() {
            self.config.gallery_hint_shown = true;
            self.persist_config();
            self.show_toast("提示：点左上角「图库」或按 G / Esc 可浏览整个文件夹", None, cx);
        }
    }

    pub fn rescan_current_dir(&mut self, cx: &mut Context<Self>) {
        let target_file = self
            .active_entry()
            .map(|entry| entry.path_for_layer(self.state.active_layer).to_path_buf());
        self.rescan_selecting_path(target_file, cx);
    }

    pub fn rescan_selecting_path(
        &mut self,
        target_file: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.current_dir.clone() else {
            return;
        };
        self.start_async_scan(dir, target_file, false, cx);
    }

    /// Quietly refreshes the current folder after an in-folder copy export while
    /// keeping the active photo texture pinned on screen without flashing.
    pub fn rescan_preserving_current(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir.clone() else {
            return;
        };
        let target_file = self
            .active_entry()
            .map(|entry| entry.path_for_layer(self.state.active_layer).to_path_buf());
        self.start_async_scan(dir, target_file, true, cx);
    }

    fn start_async_scan(
        &mut self,
        dir: PathBuf,
        target_file: Option<PathBuf>,
        seeded: bool,
        cx: &mut Context<Self>,
    ) {
        let prev_dir = self.current_dir.clone();
        let same_dir = prev_dir.as_deref() == Some(dir.as_path());
        self.current_dir = Some(dir.clone());
        let request_id = self.scan.next_request();
        let pairing = self.config.pairing_enabled;
        let sort = (self.config.sort_key, self.config.sort_order);

        let dir_for_rollback = dir.clone();
        let job = cx.background_spawn(async move {
            let subfolders = list_subdirectories(&dir);
            let scanned = scan_directory(&dir, pairing, sort);
            let initial_dims = match &scanned {
                Ok(entries) => {
                    let head_paths: Vec<PathBuf> = entries
                        .iter()
                        .take(320)
                        .map(|e| e.primary_path().to_path_buf())
                        .collect();
                    probe_oriented_dimensions_batch(&head_paths)
                }
                Err(_) => Vec::new(),
            };
            (scanned, subfolders, initial_dims)
        });
        cx.spawn(async move |this, cx| {
            let (result, subfolders, initial_dims) = job.await;
            let _ = this.update(cx, |app, cx| {
                if !app.scan.is_current(request_id) {
                    return;
                }
                app.scan.scanning = false;
                app.gallery.subfolders = subfolders;
                match result {
                    Ok(entries) => {
                        if entries.is_empty() {
                            app.clear_thumb_atlas();
                            app.clear_gallery_thumbs();
                            app.clear_navigation();
                            app.rebuild_gallery_filtered_list();
                            if !app.is_gallery_mode() {
                                app.show_toast(
                                    "当前目录未找到支持的图片、RAW 或视频文件",
                                    None,
                                    cx,
                                );
                            }
                            cx.notify();
                            return;
                        }
                        // Pre-populate exact upright original aspect ratios before first layout!
                        for (path, w, h) in initial_dims {
                            if w > 0 && h > 0 {
                                app.gallery.orig_dims.insert(path.clone(), (w, h));
                                app.gallery
                                    .aspect_ratios
                                    .insert(path, (w as f32 / h as f32).clamp(0.25, 4.0));
                            }
                        }
                        app.gallery.aspect_version = app.gallery.aspect_version.wrapping_add(1);

                        // For huge folders (>320 photos), continue probing remaining headers quietly
                        // in background chunks so scrolling deep stays locked to exact original ratios.
                        if entries.len() > 320 {
                            let tail_paths: Vec<PathBuf> = entries[320..]
                                .iter()
                                .map(|e| e.primary_path().to_path_buf())
                                .collect();
                            app.spawn_tail_dimension_probe(request_id, tail_paths, cx);
                        }

                        if app.is_gallery_mode() {
                            if !same_dir {
                                app.clear_thumb_atlas();
                                app.clear_gallery_thumbs();
                            }
                            app.clear_navigation();
                            app.state.entries = entries;
                            app.rebuild_gallery_filtered_list();
                            if let Some(target) = target_file.as_deref()
                                && let Some(f_idx) = app
                                    .gallery
                                    .filtered_indices
                                    .iter()
                                    .position(|&i| app.state.entries[i].matches_path(target))
                            {
                                app.gallery.focus_filtered_idx = f_idx;
                            }
                            app.ensure_gallery_layout();
                            app.schedule_gallery_visible_thumbs(true);
                            cx.notify();
                            return;
                        }
                        let initial_index = find_target_index(&entries, target_file.as_deref());
                        if can_merge_seeded_scan(
                            seeded,
                            app.state.compare.is_some(),
                            app.state.active_layer,
                            app.state.current_path(),
                            &entries[initial_index],
                            app.config.sticky_true_raw,
                        ) {
                            // Keep current_photo and in-flight decode intact; atomically promote
                            // the full album list, update index/scroll, and launch neighbor prefetch.
                            app.state.entries = entries;
                            app.state.current_index = initial_index;
                            app.rebuild_gallery_filtered_list();
                            app.center_filmstrip_on_active(true);
                            app.cache.update_navigation(
                                app.state.current_index,
                                app.state.last_direction,
                                &app.state.entries,
                                app.state.generation,
                                app.display_max_edge(),
                                app.state.active_layer == ActiveLayer::RawTrueSensor,
                            );
                            cx.notify();
                            return;
                        }

                        app.clear_thumb_atlas();
                        app.clear_gallery_thumbs();
                        app.clear_navigation();
                        app.state.entries = entries;
                        app.rebuild_gallery_filtered_list();
                        app.navigate_to(initial_index, false, cx);
                    }
                    Err(err) => {
                        if app.current_dir.as_deref() == Some(dir_for_rollback.as_path()) {
                            app.current_dir = prev_dir;
                        }
                        app.show_toast(format!("扫描目录失败: {err}"), None, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn spawn_tail_dimension_probe(
        &self,
        request_id: u64,
        tail_paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            for chunk in tail_paths.chunks(400) {
                let batch_paths = chunk.to_vec();
                let probed = cx
                    .background_spawn(async move { probe_oriented_dimensions_batch(&batch_paths) })
                    .await;
                let keep_going = this.update(cx, |app, cx| {
                    if !app.scan.is_current(request_id) {
                        return false;
                    }
                    let mut changed = false;
                    for (path, w, h) in probed {
                        if w > 0 && h > 0 {
                            app.gallery.orig_dims.insert(path.clone(), (w, h));
                            let ar = (w as f32 / h as f32).clamp(0.25, 4.0);
                            if app
                                .gallery
                                .aspect_ratios
                                .insert(path, ar)
                                .is_none_or(|old| (old - ar).abs() > 0.02)
                            {
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        app.gallery.aspect_version = app.gallery.aspect_version.wrapping_add(1);
                        if app.is_gallery_mode() {
                            cx.notify();
                        }
                    }
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_core::scanner::{SortKey, SortOrder};

    #[test]
    fn scan_state_supersedes_older_requests() {
        let mut state = ScanState::default();
        let first = state.next_request();
        assert!(state.scanning);
        assert!(state.is_current(first));

        let second = state.next_request();
        assert!(!state.is_current(first));
        assert!(state.is_current(second));
    }

    #[test]
    fn resolve_scan_root_and_find_target_index_work_for_files_and_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("01.jpg");
        let second = dir.path().join("02.nef");
        std::fs::write(&first, b"stub").unwrap();
        std::fs::write(&second, b"stub").unwrap();

        let (root_dir, target) = resolve_scan_root(&second).unwrap();
        assert_eq!(root_dir, dir.path());
        assert_eq!(target.as_deref(), Some(second.as_path()));

        let entries = scan_directory(&root_dir, true, (SortKey::Name, SortOrder::Asc)).unwrap();
        assert_eq!(find_target_index(&entries, target.as_deref()), 1);
        assert_eq!(find_target_index(&entries, None), 0);
    }

    #[test]
    fn single_file_seed_merges_only_when_resolved_layer_and_path_match() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_100.NEF");
        let jpg = dir.path().join("IMG_100.JPG");
        let solo = dir.path().join("IMG_200.JPG");
        std::fs::write(&raw, b"raw").unwrap();
        std::fs::write(&jpg, b"jpg").unwrap();
        std::fs::write(&solo, b"solo").unwrap();

        let seed_solo = single_photo_entry(&solo).unwrap();
        let entries = scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
        let solo_idx = find_target_index(&entries, Some(&solo));
        assert!(can_merge_seeded_scan(
            true,
            false,
            seed_solo.default_layer(),
            Some(seed_solo.primary_path()),
            &entries[solo_idx],
            false,
        ));

        // Opening a paired RAW directly seeds RawEmbeddedPreview, whereas full paired scan
        // defaults to CompanionJpg, so merge must yield to a clean layer switch.
        let seed_raw = single_photo_entry(&raw).unwrap();
        let paired_idx = find_target_index(&entries, Some(&raw));
        assert!(!can_merge_seeded_scan(
            true,
            false,
            seed_raw.default_layer(),
            Some(seed_raw.primary_path()),
            &entries[paired_idx],
            false,
        ));
    }
}
