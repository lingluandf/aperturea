//! File command orchestration decoupled from the root UI controller:
//! delete, rename, clipboard copy, save-as, drag-out export, external editors,
//! and Windows default-app registration (running Win32 dialogs/ShellExecute off the UI thread
//! to avoid re-entrant GPUI RefCell borrows).

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Context};
use lumaview_adjust::{AdjustmentFingerprint, RenderQuality, apply_adjustments_with_context};
use lumaview_codec::DecodeMode;
use lumaview_codec::raster::decode_display_frame;
use lumaview_codec::raw_preview::export_embedded_jpg_to_temp;
use lumaview_codec::transform::{
    apply_transform_bgra, reserve_unique_export_path, run_on_export_pool, save_visible_image_safe,
};
use lumaview_core::config::{
    AdjustmentExportFormat, AdjustmentSaveMode, AppConfig, StandaloneRawDragPolicy,
    temp_drag_export_dir,
};
use lumaview_core::formats::{FormatKind, all_supported_extensions, classify_path, common_image_extensions};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use lumaview_core::state::{
    ComparePane, CompareRemovalOutcome, ResolvedDragTarget, resolve_delete_targets,
    resolve_drag_targets, resolve_open_with_target, resolve_rename_targets,
};
use lumaview_platform_win::associations::{
    AssociationScope, open_windows_default_apps_page, query_association_status,
    register_associations_direct,
};
use lumaview_platform_win::display::{atomic_rename_batch, move_to_recycle_bin};
use lumaview_platform_win::drag::{DragOutcome, copy_files_to_clipboard, start_copy_drag};
use lumaview_platform_win::editors::{
    ExternalEditor, discover_installed_editors, launch_editor, open_windows_open_with_dialog,
};

use super::{AssocPreset, LumaViewApp};

struct DeletePlan {
    primary_paths: Vec<PathBuf>,
    paths: Vec<PathBuf>,
    toast_msg: String,
}

#[derive(Clone, Debug)]
pub struct PendingDeleteConfirm {
    pub primary_paths: Vec<PathBuf>,
    pub paths: Vec<PathBuf>,
    pub title: String,
    pub detail: String,
    pub is_paired_both: bool,
    pub toast_msg: String,
}

fn plan_delete_action(
    entries: &[PhotoEntry],
    target_idx: usize,
    layer: ActiveLayer,
    config: &AppConfig,
) -> Option<DeletePlan> {
    let entry = entries.get(target_idx)?;
    let paths = resolve_delete_targets(entry, layer, config);
    if paths.is_empty() {
        return None;
    }
    let toast_msg = if paths.len() > 1 {
        format!("已移入回收站：{} (RAW+JPG)", entry.stem)
    } else {
        format!("已移入回收站：{}", entry.display_name())
    };
    Some(DeletePlan {
        primary_paths: vec![entry.primary_path().to_path_buf()],
        paths,
        toast_msg,
    })
}

fn renamed_selection_target(pairs: &[(PathBuf, PathBuf)], active_path: &Path) -> Option<PathBuf> {
    pairs
        .iter()
        .find(|(src, _)| src == active_path)
        .or_else(|| pairs.first())
        .map(|(_, dst)| dst.clone())
}

/// Unique identity for an in-flight export job (photo path + adjustments + orientation + format).
pub type ExportJobKey = (PathBuf, AdjustmentFingerprint, u8, bool, bool, &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportGateReject {
    AlreadyExportingSame,
    RateLimited,
    ConcurrencyFull,
}

/// Click-rate and concurrency guard for full-resolution photo exports:
/// - Rate limit: max 2 triggers per rolling 1.0s window with >= 450ms minimum interval between clicks.
/// - Concurrency cap: max 2 active background exports globally to prevent multi-GB RAM spikes & UI stalls.
/// - In-flight deduplication: blocks duplicate triggers on the exact same photo + params + format.
#[derive(Debug, Default)]
pub struct ExportRateLimiter {
    recent_clicks: VecDeque<Instant>,
    active_keys: HashSet<ExportJobKey>,
    active_count: usize,
}

impl ExportRateLimiter {
    pub const MAX_PER_SECOND: usize = 2;
    pub const MIN_INTERVAL: Duration = Duration::from_millis(450);
    pub const MAX_CONCURRENT: usize = 2;

    pub fn try_acquire(
        &mut self,
        key: ExportJobKey,
        now: Instant,
    ) -> Result<(), ExportGateReject> {
        if self.active_keys.contains(&key) {
            return Err(ExportGateReject::AlreadyExportingSame);
        }
        if self.active_count >= Self::MAX_CONCURRENT {
            return Err(ExportGateReject::ConcurrencyFull);
        }
        while let Some(&front) = self.recent_clicks.front() {
            if now.saturating_duration_since(front) >= Duration::from_secs(1) {
                self.recent_clicks.pop_front();
            } else {
                break;
            }
        }
        if let Some(&last) = self.recent_clicks.back()
            && now.saturating_duration_since(last) < Self::MIN_INTERVAL
        {
            return Err(ExportGateReject::RateLimited);
        }
        if self.recent_clicks.len() >= Self::MAX_PER_SECOND {
            return Err(ExportGateReject::RateLimited);
        }
        self.recent_clicks.push_back(now);
        self.active_keys.insert(key);
        self.active_count += 1;
        Ok(())
    }

    pub fn release(&mut self, key: &ExportJobKey) {
        if self.active_keys.remove(key) {
            self.active_count = self.active_count.saturating_sub(1);
        }
    }

    pub fn active_count(&self) -> usize {
        self.active_count
    }

    pub fn is_busy(&self) -> bool {
        self.active_count > 0
    }
}

impl LumaViewApp {
    pub fn prewarm_standalone_raw_drag_export(&self, entry: &PhotoEntry) {
        if self.config.standalone_raw_drag_policy != StandaloneRawDragPolicy::ExtractEmbeddedJpg {
            return;
        }
        if entry.is_paired() {
            return;
        }
        let Some(raw_path) = entry.raw_path.clone() else {
            return;
        };
        if self.drag_export_cache.lock().contains_key(&raw_path) {
            return;
        }
        if !self.drag_export_in_flight.lock().insert(raw_path.clone()) {
            return;
        }
        let cache = Arc::clone(&self.drag_export_cache);
        let in_flight = Arc::clone(&self.drag_export_in_flight);
        let tx = self.drag_export_tx.clone();
        std::thread::spawn(move || {
            let res = export_embedded_jpg_to_temp(&raw_path, &temp_drag_export_dir())
                .map_err(|e| e.to_string());
            if let Ok(ref out) = res {
                cache.lock().insert(raw_path.clone(), out.clone());
            }
            in_flight.lock().remove(&raw_path);
            let _ = tx.send((raw_path, res));
        });
    }

    pub fn trigger_drag_out_for_entry(&mut self, entry: &PhotoEntry, cx: &mut Context<Self>) {
        if self.outbound_drag_active {
            return;
        }
        let layer = if self.active_entry().is_some_and(|e| e == entry) {
            self.state.active_layer
        } else {
            entry.default_layer()
        };
        let target = resolve_drag_targets(entry, layer, &self.config);
        let label = target.label();

        let paths: Vec<PathBuf> = match target {
            ResolvedDragTarget::PhysicalFiles(paths) => paths,
            ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw_path) => {
                let cached = self
                    .drag_export_cache
                    .lock()
                    .get(&raw_path)
                    .cloned()
                    .filter(|p| p.exists());
                if let Some(p) = cached {
                    vec![p]
                } else {
                    self.prewarm_standalone_raw_drag_export(entry);
                    self.show_toast(
                        format!("正在后台导出内嵌高清 JPG ({label})，稍候再拖即可秒复制"),
                        Some(self.palette().accent),
                        cx,
                    );
                    return;
                }
            }
        };

        self.outbound_drag_active = true;
        self.canvas_dragging = false;
        self.drag_origin = None;
        self.pending_drag_out = None;
        log::info!("Starting outbound OLE copy drag ({label})");

        // Defer the native drag until this GPUI mouse callback has returned, then run
        // DoDragDrop on the same UI/input thread that received WM_LBUTTONDOWN.  Moving
        // it to a worker thread makes QueryContinueDrag observe MK_LBUTTON=0 and causes
        // Windows to finish the drag immediately, which also removes the copy cursor.
        cx.spawn(async move |this, cx| {
            let result = start_copy_drag(paths).map_err(|e| e.to_string());
            let _ = this.update(cx, |app, cx| {
                app.outbound_drag_active = false;
                app.outbound_drag_finished_at = Some(std::time::Instant::now());
                app.canvas_dragging = false;
                app.drag_origin = None;
                app.pending_drag_out = None;
                match result {
                    Ok(DragOutcome::Copied) => {
                        log::info!("Outbound OLE copy drag completed: {label}");
                        app.show_toast(
                            format!("已复制至目标文件夹：{label}"),
                            Some(app.palette().accent),
                            cx,
                        );
                    }
                    Ok(DragOutcome::Cancelled) => {
                        log::info!("Outbound OLE copy drag cancelled");
                        app.show_toast("已取消拖拽复制", None, cx);
                    }
                    Err(e) => {
                        log::warn!("Outbound OLE copy drag failed: {e}");
                        app.show_toast(format!("拖拽复制失败: {e}"), None, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Copies the selected gallery entries (or the currently focused entry) as real Windows
    /// `CF_HDROP` files onto the system clipboard so `Ctrl+V` pastes directly into Desktop / WeChat.
    pub fn copy_gallery_selection_files(&mut self, cx: &mut Context<Self>) {
        let mut indices: Vec<usize> = if !self.gallery.selected_entries.is_empty() {
            self.gallery.selected_entries.iter().copied().collect()
        } else if let Some(&e_idx) = self
            .gallery
            .filtered_indices
            .get(self.gallery.focus_filtered_idx)
        {
            vec![e_idx]
        } else {
            return;
        };
        indices.sort_unstable();

        let mut paths = Vec::new();
        for idx in &indices {
            if let Some(entry) = self.state.entries.get(*idx) {
                match resolve_drag_targets(entry, entry.default_layer(), &self.config) {
                    ResolvedDragTarget::PhysicalFiles(ps) => paths.extend(ps),
                    ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw) => paths.push(raw),
                }
            }
        }
        if paths.is_empty() {
            return;
        }
        let file_count = paths.len();
        let job = cx.background_spawn(async move {
            copy_files_to_clipboard(&paths).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => app.show_toast(
                    format!("已复制 {file_count} 个文件（可直接 Ctrl+V 粘贴到桌面 / 微信 / 文件夹）"),
                    Some(app.palette().accent),
                    cx,
                ),
                Err(e) => app.show_toast(format!("复制文件失败: {e}"), None, cx),
            });
        })
        .detach();
    }

    /// Drag-out copy from Gallery: drags all selected items (or the clicked item if unselected)
    /// into Explorer or any external Windows application via native OLE DoDragDrop.
    pub fn trigger_drag_out_for_gallery_selection(
        &mut self,
        clicked_entry_idx: usize,
        cx: &mut Context<Self>,
    ) {
        if self.outbound_drag_active {
            return;
        }
        let indices: Vec<usize> = if self.gallery.selected_entries.contains(&clicked_entry_idx)
            && self.gallery.selected_entries.len() > 1
        {
            let mut v: Vec<usize> = self.gallery.selected_entries.iter().copied().collect();
            v.sort_unstable();
            v
        } else {
            if let Some(entry) = self.state.entries.get(clicked_entry_idx).cloned() {
                self.trigger_drag_out_for_entry(&entry, cx);
            }
            return;
        };

        let mut paths = Vec::new();
        for idx in &indices {
            if let Some(entry) = self.state.entries.get(*idx) {
                match resolve_drag_targets(entry, entry.default_layer(), &self.config) {
                    ResolvedDragTarget::PhysicalFiles(ps) => paths.extend(ps),
                    ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw) => paths.push(raw),
                }
            }
        }
        if paths.is_empty() {
            return;
        }
        let label = format!("{} 个文件", paths.len());
        self.outbound_drag_active = true;
        cx.spawn(async move |this, cx| {
            let result = start_copy_drag(paths).map_err(|e| e.to_string());
            let _ = this.update(cx, |app, cx| {
                app.outbound_drag_active = false;
                app.outbound_drag_finished_at = Some(std::time::Instant::now());
                match result {
                    Ok(DragOutcome::Copied) => app.show_toast(
                        format!("已复制至目标文件夹：{label}"),
                        Some(app.palette().accent),
                        cx,
                    ),
                    Ok(DragOutcome::Cancelled) => app.show_toast("已取消拖拽复制", None, cx),
                    Err(e) => app.show_toast(format!("拖拽复制失败: {e}"), None, cx),
                }
            });
        })
        .detach();
    }

    /// Humane delete entry point for Gallery mode: supports both multi-selection and focused item.
    pub fn request_delete_gallery_selection(&mut self, cx: &mut Context<Self>) {
        if self.delete_in_flight {
            return;
        }
        let mut target_indices: Vec<usize> = if !self.gallery.selected_entries.is_empty() {
            self.gallery.selected_entries.iter().copied().collect()
        } else if let Some(&e_idx) = self
            .gallery
            .filtered_indices
            .get(self.gallery.focus_filtered_idx)
        {
            vec![e_idx]
        } else {
            return;
        };
        target_indices.sort_unstable();

        let mut primary_paths = Vec::new();
        let mut physical_paths = Vec::new();
        let mut any_paired_both = false;
        for idx in &target_indices {
            if let Some(entry) = self.state.entries.get(*idx) {
                let resolved = resolve_delete_targets(entry, entry.default_layer(), &self.config);
                if resolved.len() > 1 {
                    any_paired_both = true;
                }
                primary_paths.push(entry.primary_path().to_path_buf());
                physical_paths.extend(resolved);
            }
        }
        if physical_paths.is_empty() {
            return;
        }

        let count = primary_paths.len();
        let toast_msg = if count == 1 {
            let name = primary_paths[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("文件");
            format!("已移入回收站：{name}")
        } else {
            format!("已将 {count} 项 ({} 个文件) 移入回收站", physical_paths.len())
        };
        let plan = DeletePlan {
            primary_paths: primary_paths.clone(),
            paths: physical_paths.clone(),
            toast_msg: toast_msg.clone(),
        };

        if self.skip_delete_confirm_session {
            self.execute_delete_plan(plan, cx);
            return;
        }

        let title = if count == 1 {
            if any_paired_both {
                "将 RAW + JPG 双文件移入回收站？".to_owned()
            } else {
                "将此文件移入回收站？".to_owned()
            }
        } else {
            format!("将选中的 {count} 个项目移入回收站？")
        };
        let names: Vec<String> = physical_paths
            .iter()
            .take(4)
            .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(ToOwned::to_owned))
            .collect();
        let detail = if physical_paths.len() > 4 {
            format!("{} 等共 {} 个文件", names.join("、"), physical_paths.len())
        } else {
            names.join("  +  ")
        };

        self.active_tooltip = None;
        self.close_menus(cx);
        self.pending_delete_confirm = Some(PendingDeleteConfirm {
            primary_paths,
            paths: physical_paths,
            title,
            detail,
            is_paired_both: any_paired_both,
            toast_msg,
        });
        self.delete_confirm_presence.open();
        cx.notify();
    }

    /// Humane delete entry point: opens a lightweight confirmation modal showing exact file(s)
    /// (and whether RAW+JPG will both be moved to Recycle Bin), unless the user opted into
    /// session-wide skip ("本次运行不再提示") during fast culling.
    pub fn request_delete_current(&mut self, cx: &mut Context<Self>) {
        if self.delete_in_flight {
            return;
        }
        let Some(layer) = self.visible_delete_layer() else {
            self.show_toast("尚未显示目标照片，已取消删除", None, cx);
            return;
        };
        let target_idx = self
            .state
            .compare
            .map(|c| c.active_index())
            .unwrap_or(self.state.current_index);
        let Some(plan) = plan_delete_action(&self.state.entries, target_idx, layer, &self.config)
        else {
            return;
        };

        if self.skip_delete_confirm_session {
            self.execute_delete_plan(plan, cx);
            return;
        }

        let pane_prefix = self.state.compare.map(|c| match c.focused {
            ComparePane::Left => "【左侧钉选图】",
            ComparePane::Right => "【右侧候选图】",
        });
        let file_names: Vec<String> = plan
            .paths
            .iter()
            .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(ToOwned::to_owned))
            .collect();
        let is_paired_both = plan.paths.len() > 1;
        let title = if is_paired_both {
            format!("{}将 RAW + JPG 双文件移入回收站？", pane_prefix.unwrap_or(""))
        } else {
            format!("{}将此文件移入回收站？", pane_prefix.unwrap_or(""))
        };
        let detail = file_names.join("  +  ");
        self.active_tooltip = None;
        self.close_menus(cx);
        self.pending_delete_confirm = Some(PendingDeleteConfirm {
            primary_paths: plan.primary_paths,
            paths: plan.paths,
            title,
            detail,
            is_paired_both,
            toast_msg: plan.toast_msg,
        });
        self.delete_confirm_presence.open();
        cx.notify();
    }

    pub fn confirm_pending_delete(&mut self, cx: &mut Context<Self>) {
        self.delete_confirm_presence.close();
        let Some(pending) = self.pending_delete_confirm.take() else {
            cx.notify();
            return;
        };
        self.execute_delete_plan(
            DeletePlan {
                primary_paths: pending.primary_paths,
                paths: pending.paths,
                toast_msg: pending.toast_msg,
            },
            cx,
        );
    }

    pub fn cancel_pending_delete(&mut self, cx: &mut Context<Self>) {
        self.delete_confirm_presence.close();
        self.pending_delete_confirm = None;
        cx.notify();
    }

    pub fn delete_current_to_trash(&mut self, cx: &mut Context<Self>) {
        if self.delete_in_flight {
            return;
        }
        let Some(layer) = self.visible_delete_layer() else {
            self.show_toast("尚未显示目标照片，已取消删除", None, cx);
            return;
        };
        let target_idx = self
            .state
            .compare
            .map(|c| c.active_index())
            .unwrap_or(self.state.current_index);
        let Some(plan) = plan_delete_action(&self.state.entries, target_idx, layer, &self.config)
        else {
            return;
        };
        self.execute_delete_plan(plan, cx);
    }

    fn execute_delete_plan(&mut self, plan: DeletePlan, cx: &mut Context<Self>) {
        self.delete_in_flight = true;
        let paths = plan.paths.clone();
        let job = cx.background_spawn(async move {
            move_to_recycle_bin(&paths).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| {
                app.delete_in_flight = false;
                match result {
                    Ok(()) => app.apply_delete_success(plan, cx),
                    Err(e) => app.show_toast(format!("删除失败: {e}"), None, cx),
                }
            });
        })
        .detach();
    }

    fn apply_delete_success(&mut self, plan: DeletePlan, cx: &mut Context<Self>) {
        if self.is_gallery_mode() || plan.primary_paths.len() > 1 {
            self.state.entries.retain(|entry| {
                !plan
                    .primary_paths
                    .iter()
                    .any(|deleted| entry.matches_path(deleted))
            });
            for deleted in &plan.primary_paths {
                self.retired_images
                    .retire_opt(self.gallery.thumbs.remove(deleted));
                self.retired_images
                    .retire_opt(self.thumb_images.remove(deleted));
                self.gallery.aspect_ratios.remove(deleted);
                self.gallery.failed_thumbs.remove(deleted);
            }
            self.gallery.clear_selection();
            if self.state.entries.is_empty() {
                self.clear_navigation();
            } else {
                self.state.current_index = self
                    .state
                    .current_index
                    .min(self.state.entries.len() - 1);
            }
            self.rebuild_gallery_filtered_list();
            self.ensure_gallery_layout();
            self.schedule_gallery_visible_thumbs(true);
            self.show_toast(plan.toast_msg, None, cx);
            return;
        }

        let Some(primary_path) = plan.primary_paths.first() else {
            self.show_toast(plan.toast_msg, None, cx);
            return;
        };
        let Some(target_idx) = self
            .state
            .entries
            .iter()
            .position(|entry| entry.matches_path(primary_path))
        else {
            self.show_toast(plan.toast_msg, None, cx);
            return;
        };
        self.state.entries.remove(target_idx);
        self.rebuild_gallery_filtered_list();
        if self.state.entries.is_empty() {
            self.clear_navigation();
            if self.current_dir.is_some() {
                self.gallery
                    .set_view_mode_instant(crate::views::gallery::ViewMode::Gallery);
            }
        } else if let Some(mut cmp) = self.state.compare {
            match cmp.on_entry_removed(target_idx, self.state.entries.len()) {
                CompareRemovalOutcome::ExitCompare { remaining_index } => {
                    self.clear_compare();
                    self.navigate_to(remaining_index, false, cx);
                }
                CompareRemovalOutcome::KeepBoth {
                    reload_left,
                    reload_right,
                } => {
                    self.state.compare = Some(cmp);
                    self.state.current_index = cmp.right_index;
                    if reload_left {
                        let old_left = self.compare_left_photo.take();
                        self.retire_photo(old_left);
                        self.compare_left_layer =
                            self.state.entries[cmp.left_index].default_layer();
                        self.request_missing_left();
                    }
                    if reload_right {
                        self.navigate_to(cmp.right_index, false, cx);
                    }
                }
            }
        } else {
            let next_idx = target_idx.min(self.state.entries.len() - 1);
            self.navigate_to(next_idx, false, cx);
        }
        // Show delete confirmation toast AFTER navigate_to so navigation doesn't dismiss it
        self.show_toast(plan.toast_msg, None, cx);
    }

    pub fn copy_image_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let photo_opt = if self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left)
        {
            self.compare_left_photo.as_ref()
        } else {
            self.current_photo.as_ref()
        };
        let Some(photo) = photo_opt else {
            return;
        };
        let frame = Arc::clone(&photo.display_frame);
        let tx = self.clipboard_tx.clone();
        self.show_toast("正在复制到剪贴板...", None, cx);
        std::thread::spawn(move || {
            let mut rgba = frame.bgra_pixels.as_ref().clone();
            for px in rgba.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            let res = arboard::Clipboard::new()
                .map_err(|e| e.to_string())
                .and_then(|mut cb| {
                    cb.set_image(arboard::ImageData {
                        width: frame.width as usize,
                        height: frame.height as usize,
                        bytes: std::borrow::Cow::Owned(rgba),
                    })
                    .map_err(|e| e.to_string())
                });
            let _ = tx.send(res);
        });
    }

    pub fn open_file_picker(&mut self, cx: &mut Context<Self>) {
        let exts: Vec<&'static str> = all_supported_extensions().to_vec();
        // Run native Win32 modal dialog off GPUI's UI thread so WndProc never re-enters a mutable borrow.
        let job = cx.background_spawn(async move {
            rfd::FileDialog::new()
                .set_title("选择图片、相机 RAW 或视频文件")
                .add_filter("图片、RAW 与视频", &exts)
                .pick_file()
        });
        cx.spawn(async move |this, cx| {
            let Some(file) = job.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.open_path(&file, cx);
            });
        })
        .detach();
    }

    pub fn open_folder_picker(&mut self, cx: &mut Context<Self>) {
        let start_dir = self.current_dir.clone();
        let job = cx.background_spawn(async move {
            let mut dlg = rfd::FileDialog::new().set_title("选择文件夹以图库浏览");
            if let Some(dir) = start_dir
                && dir.is_dir()
            {
                dlg = dlg.set_directory(dir);
            }
            dlg.pick_folder()
        });
        cx.spawn(async move |this, cx| {
            let Some(dir) = job.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.navigate_folder_with_history(dir, cx);
            });
        })
        .detach();
    }

    pub fn save_visible_dialog(&mut self, cx: &mut Context<Self>) {
        let viewing_left = self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left);
        if !viewing_left && self.current_video_path().is_some() {
            return;
        }
        let photo = if viewing_left {
            self.compare_left_photo.as_ref().or(self.current_photo.as_ref())
        } else {
            self.current_photo.as_ref()
        };
        let Some(photo) = photo else {
            return;
        };
        let source_path = photo.path.clone();
        let transform = photo.transform;
        let params = if viewing_left {
            lumaview_adjust::AdjustmentParams::default()
        } else {
            self.adjustment.params().clamped()
        };
        let params_fp = params.fingerprint();
        let fallback_display = Arc::clone(&photo.display_frame);
        let viewer_gen = self.state.generation;
        let is_raw = classify_path(&source_path)
            .is_some_and(|info| info.kind == FormatKind::CameraRaw);
        let prefer_true_raw = is_raw || self.state.active_layer == ActiveLayer::RawTrueSensor;

        let jpeg_quality = self.config.adjustment_jpeg_quality;
        let default_ext = match self.config.adjustment_export_format {
            AdjustmentExportFormat::Jpeg => "jpg",
            AdjustmentExportFormat::Tiff => "tiff",
            AdjustmentExportFormat::Png => "png",
        };
        let job_key: ExportJobKey = (
            source_path.clone(),
            params_fp,
            transform.quarter_turns,
            transform.flip_h,
            transform.flip_v,
            default_ext,
        );
        match self.export_limiter.try_acquire(job_key.clone(), Instant::now()) {
            Ok(()) => {}
            Err(ExportGateReject::AlreadyExportingSame) => {
                self.show_toast("正在导出当前图片，请稍候…", None, cx);
                return;
            }
            Err(ExportGateReject::RateLimited) => {
                self.show_toast("点击过快，每秒最多触发 2 次导出", None, cx);
                return;
            }
            Err(ExportGateReject::ConcurrencyFull) => {
                self.show_toast("已有导出任务在进行中，请稍候片刻", None, cx);
                return;
            }
        }

        // Reuse already-rendered full-resolution frame when its fingerprint matches;
        // otherwise pass already-decoded full-res source or decode full-res off UI thread.
        let cached_adjusted_full = self
            .full_res_frame
            .as_ref()
            .filter(|_| {
                self.full_res_adjusted_fp == Some(params_fp)
                    && self
                        .full_res_requested_for
                        .as_ref()
                        .is_some_and(|(g, p)| *g == viewer_gen && p == &source_path)
            })
            .cloned();
        let cached_source_full = self
            .full_res_source_frame
            .as_ref()
            .filter(|(g, p, _)| *g == viewer_gen && p == &source_path)
            .map(|(_, _, f)| Arc::clone(f));

        let stem = source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image")
            .to_owned();
        let default_name = format!("{stem}-adjusted.{default_ext}");
        let save_mode = self.config.adjustment_save_mode;
        let source_dir = source_path.parent().map(PathBuf::from);
        let subfolder = self.config.sanitized_adjustment_subfolder();
        let semantic_masks = self.adjustment.semantic_masks();
        let models_dir = lumaview_core::config::ai_models_dir();
        let cache_dir = lumaview_core::config::npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let will_run_full_denoise = params.has_ai_denoise() && self.model_pack_status.has_drunet;
        let start_toast = if will_run_full_denoise {
            "正在 NPU 全分辨率分块降噪并保存副本…"
        } else if save_mode != AdjustmentSaveMode::AskEveryTime {
            "正在导出全分辨率副本…"
        } else {
            ""
        };
        if !start_toast.is_empty() {
            self.show_toast(start_toast, Some(self.palette().accent), cx);
        } else {
            cx.notify();
        }

        let job = cx.background_spawn(async move {
            let configured_dir = match save_mode {
                AdjustmentSaveMode::Desktop => dirs::desktop_dir(),
                AdjustmentSaveMode::Subfolder => source_dir.map(|dir| dir.join(&subfolder)),
                AdjustmentSaveMode::AskEveryTime => None,
            };
            let (dest, reserved_placeholder) = if let Some(dir) = configured_dir {
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    return Some((dir, Err(format!("无法创建导出目录: {err}")), None, None));
                }
                match reserve_unique_export_path(&dir, &stem, default_ext) {
                    Ok(path) => (path, true),
                    Err(err) => {
                        return Some((dir, Err(format!("无法分配唯一导出文件名: {err}")), None, None));
                    }
                }
            } else {
                (
                    rfd::FileDialog::new()
                        .set_title("保存调色副本（不会覆盖原图）")
                        .set_file_name(&default_name)
                        .add_filter("JPEG", &["jpg", "jpeg"])
                        .add_filter("PNG", &["png"])
                        .add_filter("TIFF", &["tif", "tiff"])
                        .add_filter("WebP", &["webp"])
                        .save_file()?,
                    false,
                )
            };

            // Produce & encode the full-resolution frame inside the core-capped export pool
            // so heavy 45MP Rayon work always leaves >=2 cores free for the 120Hz UI thread.
            let (export_frame, newly_decoded_source, newly_rendered_full, res) =
                run_on_export_pool(|| {
                    let mut newly_decoded_source = None;
                    let mut newly_rendered_full = None;
                    let export_frame = if let Some(full_adj) = cached_adjusted_full {
                        if transform.is_identity() {
                            full_adj
                        } else {
                            Arc::new(apply_transform_bgra(&full_adj, transform))
                        }
                    } else {
                        let raw_full = if let Some(src_full) = cached_source_full {
                            Ok(src_full)
                        } else {
                            let mode = if prefer_true_raw {
                                DecodeMode::TrueRaw
                            } else {
                                DecodeMode::FastPreview
                            };
                            decode_display_frame(&source_path, 0, None, mode)
                                .or_else(|err| {
                                    if prefer_true_raw {
                                        decode_display_frame(
                                            &source_path,
                                            0,
                                            None,
                                            DecodeMode::FastPreview,
                                        )
                                    } else {
                                        Err(err)
                                    }
                                })
                                .map(|f| {
                                    let arc = Arc::new(f);
                                    newly_decoded_source = Some(Arc::clone(&arc));
                                    arc
                                })
                        };
                        match raw_full {
                            Ok(full_src) => {
                                let oriented = if transform.is_identity() {
                                    full_src
                                } else {
                                    Arc::new(apply_transform_bgra(&full_src, transform))
                                };
                                let base_full = if will_run_full_denoise {
                                    match crate::film_bridge::run_drunet_denoise_frame(
                                        &oriented,
                                        params.ai_denoise,
                                        &models_dir,
                                        &cache_dir,
                                        hw_pref,
                                        None,
                                        |_, _| {},
                                    ) {
                                        Ok((denoised, _, _)) => Arc::new(denoised),
                                        Err(e) => {
                                            log::warn!("全分辨率 DRUNet 降噪回退原图: {e}");
                                            oriented
                                        }
                                    }
                                } else {
                                    oriented
                                };
                                if params.is_identity() {
                                    base_full
                                } else {
                                    match apply_adjustments_with_context(
                                        &base_full,
                                        &params,
                                        RenderQuality::Full,
                                        semantic_masks.as_deref(),
                                        None,
                                    ) {
                                        Ok(adj) => {
                                            let arc = Arc::new(adj);
                                            if transform.is_identity() {
                                                newly_rendered_full = Some(Arc::clone(&arc));
                                            }
                                            arc
                                        }
                                        Err(e) => {
                                            return (
                                                base_full,
                                                newly_decoded_source,
                                                None,
                                                Err(e.to_string()),
                                            );
                                        }
                                    }
                                }
                            }
                            Err(_) => fallback_display,
                        }
                    };

                    let res =
                        save_visible_image_safe(&export_frame, &source_path, &dest, jpeg_quality)
                            .map_err(|e| e.to_string());
                    (export_frame, newly_decoded_source, newly_rendered_full, res)
                });
            let _ = export_frame;
            if res.is_err() && reserved_placeholder {
                let _ = std::fs::remove_file(&dest);
            }
            Some((dest, res, newly_decoded_source, newly_rendered_full))
        });
        cx.spawn(async move |this, cx| {
            let outcome = job.await;
            let _ = this.update(cx, |app, cx| {
                app.export_limiter.release(&job_key);
                let Some((dest, res, decoded_src, rendered_adj)) = outcome else {
                    cx.notify();
                    return;
                };
                // Cache full-resolution decoded source & adjusted output back for instant re-export
                if app.state.generation == viewer_gen
                    && app.state.current_path() == Some(job_key.0.as_path())
                {
                    if let Some(src_full) = decoded_src {
                        app.full_res_source_frame = Some((viewer_gen, job_key.0.clone(), src_full));
                    }
                    if let Some(adj_full) = rendered_adj
                        && app.adjustment.params().clamped().fingerprint() == params_fp
                    {
                        app.full_res_requested_for = Some((viewer_gen, job_key.0.clone()));
                        app.full_res_frame = Some(adj_full);
                        app.full_res_adjusted_fp = Some(params_fp);
                    }
                }
                match res {
                    Ok(()) => {
                        // Only refresh album silently if exported directly into the current viewed dir,
                        // preserving the active original photo without flashing or index jumping.
                        if let (Some(cur_dir), Some(dest_parent)) =
                            (app.current_dir.as_deref(), dest.parent())
                            && cur_dir == dest_parent
                        {
                            app.rescan_preserving_current(cx);
                        }
                        app.show_toast(
                            format!(
                                "已保存副本：{}",
                                dest.file_name().and_then(|s| s.to_str()).unwrap_or("")
                            ),
                            Some(app.palette().accent),
                            cx,
                        );
                    }
                    Err(e) => app.show_toast(format!("保存失败: {e}"), None, cx),
                }
            });
        })
        .detach();
    }

    pub fn open_rename_modal(&mut self, cx: &mut Context<Self>) {
        let Some(stem) = self.active_entry().map(|e| e.stem.clone()) else {
            return;
        };
        self.active_tooltip = None;
        self.close_menus(cx);
        self.rename_buffer.set_text_selected_all(stem);
        self.rename_error = None;
        self.rename_presence.open();
        cx.notify();
    }

    pub fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry().cloned() else {
            return;
        };
        let target_stem = self.rename_buffer.text().to_owned();
        let pairs = match resolve_rename_targets(&entry, &target_stem) {
            Ok(pairs) => pairs,
            Err(e) => {
                self.rename_error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let next_selected =
            renamed_selection_target(&pairs, entry.path_for_layer(self.state.active_layer));
        let job = cx.background_spawn(async move {
            atomic_rename_batch(&pairs).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => {
                    app.rename_presence.close();
                    app.show_toast(
                        format!("已重命名为：{target_stem}"),
                        Some(app.palette().accent),
                        cx,
                    );
                    app.rescan_selecting_path(next_selected, cx);
                }
                Err(e) => {
                    app.rename_error = Some(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn register_associations_directly(&mut self, preset: AssocPreset, cx: &mut Context<Self>) {
        let Ok(exe) = std::env::current_exe() else {
            self.show_toast("无法定位当前程序路径", None, cx);
            return;
        };
        let exts = match preset {
            AssocPreset::Common => common_image_extensions(),
            AssocPreset::AllWithRaw => all_supported_extensions(),
        };
        self.show_toast("正在直接写入本机文件关联...", Some(self.palette().accent), cx);

        // Register HKCU ProgID + (Default) + OpenWithProgids + Capabilities directly without
        // forcefully popping up the Windows Settings window.
        let job = cx.background_spawn(async move {
            let res = register_associations_direct(&exe, exts).map_err(|e| e.to_string())?;
            let all_statuses = query_association_status(all_supported_extensions());
            Ok::<_, String>((res.registered_count, res.direct_default_count, all_statuses))
        });

        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok((n, direct_def, all_statuses)) => {
                    app.assoc_statuses = all_statuses;
                    app.config.first_run_prompt_completed = true;
                    app.persist_config();
                    app.first_run_presence.close();
                    let msg = if direct_def >= n {
                        format!("已直接完成 {n} 种格式注册并全部设为默认")
                    } else {
                        format!(
                            "已直接注册 {n} 种格式（{direct_def} 种已立即默认，右键「打开方式」已全部就绪）"
                        )
                    };
                    app.show_toast(msg, Some(app.palette().accent), cx);
                }
                Err(e) => {
                    app.show_toast(format!("注册关联失败: {e}"), None, cx);
                }
            });
        })
        .detach();
    }

    pub fn open_system_default_apps_settings(&mut self, cx: &mut Context<Self>) {
        let job = cx.background_spawn(async move {
            open_windows_default_apps_page(AssociationScope::CurrentUser).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            if let Err(err) = job.await {
                let _ = this.update(cx, |app, cx| {
                    app.show_toast(format!("打开系统默认应用设置失败：{err}"), None, cx);
                });
            }
        })
        .detach();
    }

    pub fn launch_external_editor(&mut self, editor: &ExternalEditor, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else {
            return;
        };
        let target =
            resolve_open_with_target(entry, self.state.active_layer, editor.is_pro_raw_editor);
        self.close_menus(cx);
        match launch_editor(editor, &target) {
            Ok(()) => self.show_toast(format!("正在使用 {} 打开...", editor.name), None, cx),
            Err(e) => self.show_toast(format!("启动失败: {e}"), None, cx),
        }
    }

    pub fn open_system_open_with(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else {
            return;
        };
        let target = entry.path_for_layer(self.state.active_layer).to_path_buf();
        self.close_menus(cx);
        let _ = open_windows_open_with_dialog(&target);
    }

    pub fn pick_custom_editor(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        let job = cx.background_spawn(async move {
            rfd::FileDialog::new()
                .set_title("选择外部修图程序 (.exe)")
                .add_filter("可执行程序", &["exe"])
                .pick_file()
        });
        cx.spawn(async move |this, cx| {
            let Some(exe) = job.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.config.custom_external_editor = Some(exe);
                app.persist_config();
                app.editors =
                    discover_installed_editors(app.config.custom_external_editor.as_deref());
                app.show_toast("已添加自定义外部编辑器", Some(app.palette().accent), cx);
            });
        })
        .detach();
    }

    pub fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        let dir = lumaview_core::config::logs_dir();
        let job = cx.background_spawn(async move {
            let _ = std::fs::create_dir_all(&dir);
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            if let Err(err) = job.await {
                let _ = this.update(cx, |app, cx| {
                    app.show_toast(format!("打开日志目录失败: {err}"), None, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_core::config::PairedDeletePolicy;
    use lumaview_core::scanner::{SortKey, SortOrder, scan_directory};

    #[test]
    fn plan_delete_action_respects_paired_delete_policy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("IMG_001.NEF"), b"raw").unwrap();
        std::fs::write(dir.path().join("IMG_001.JPG"), b"jpg").unwrap();
        let entries = scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();

        let mut cfg = AppConfig {
            paired_delete_policy: PairedDeletePolicy::BothFiles,
            ..AppConfig::default()
        };
        let both = plan_delete_action(&entries, 0, ActiveLayer::CompanionJpg, &cfg).unwrap();
        assert_eq!(both.paths.len(), 2);
        assert!(both.toast_msg.contains("RAW+JPG"));

        cfg.paired_delete_policy = PairedDeletePolicy::ActiveOnly;
        let single = plan_delete_action(&entries, 0, ActiveLayer::CompanionJpg, &cfg).unwrap();
        assert_eq!(single.paths.len(), 1);
        assert!(!single.toast_msg.contains("RAW+JPG"));
    }

    #[test]
    fn renamed_selection_target_stays_on_renamed_file_instead_of_jumping_to_index_zero() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_047.CR3");
        let jpg = dir.path().join("IMG_047.JPG");
        std::fs::write(&raw, b"raw").unwrap();
        std::fs::write(&jpg, b"jpg").unwrap();
        let entries = scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
        let pairs = resolve_rename_targets(&entries[0], "日落_047").unwrap();

        assert_eq!(
            renamed_selection_target(&pairs, &jpg),
            Some(dir.path().join("日落_047.JPG"))
        );
        assert_eq!(
            renamed_selection_target(&pairs, &raw),
            Some(dir.path().join("日落_047.CR3"))
        );
    }

    #[test]
    fn export_rate_limiter_enforces_per_second_cooldown_dedup_and_concurrency() {
        let mut limiter = ExportRateLimiter::default();
        let t0 = Instant::now();
        let k1: ExportJobKey = (
            PathBuf::from("a.jpg"),
            AdjustmentFingerprint::IDENTITY,
            0,
            false,
            false,
            "jpg",
        );
        let k2: ExportJobKey = (
            PathBuf::from("b.jpg"),
            AdjustmentFingerprint::IDENTITY,
            0,
            false,
            false,
            "jpg",
        );
        let k3: ExportJobKey = (
            PathBuf::from("c.jpg"),
            AdjustmentFingerprint::IDENTITY,
            0,
            false,
            false,
            "jpg",
        );

        // 1st click succeeds
        assert_eq!(limiter.try_acquire(k1.clone(), t0), Ok(()));
        // Duplicate click on same photo/params while running is rejected immediately
        assert_eq!(
            limiter.try_acquire(k1.clone(), t0 + Duration::from_millis(500)),
            Err(ExportGateReject::AlreadyExportingSame)
        );
        // Different photo clicked within 450ms cooldown is rate-limited
        assert_eq!(
            limiter.try_acquire(k2.clone(), t0 + Duration::from_millis(200)),
            Err(ExportGateReject::RateLimited)
        );
        // After 500ms (>= 450ms), 2nd distinct photo succeeds (2/sec cap reached)
        assert_eq!(
            limiter.try_acquire(k2.clone(), t0 + Duration::from_millis(500)),
            Ok(())
        );
        // 3rd concurrent export is rejected by concurrency cap
        assert_eq!(
            limiter.try_acquire(k3.clone(), t0 + Duration::from_millis(950)),
            Err(ExportGateReject::ConcurrencyFull)
        );
        // Release k1, but still 2 triggers within the 1.0s rolling window -> rate-limited
        limiter.release(&k1);
        assert_eq!(
            limiter.try_acquire(k3.clone(), t0 + Duration::from_millis(960)),
            Err(ExportGateReject::RateLimited)
        );
        // Once > 1.0s has elapsed since t0, 3rd export succeeds cleanly
        assert_eq!(
            limiter.try_acquire(k3.clone(), t0 + Duration::from_millis(1050)),
            Ok(())
        );
        limiter.release(&k2);
        limiter.release(&k3);
        assert!(!limiter.is_busy());
    }
}
