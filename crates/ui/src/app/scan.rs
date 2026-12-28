//! Asynchronous directory scanning so opening folders with thousands of photos
//! never blocks the GPUI UI thread, with request-ID superseding for rapid switches.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context};
use lumaview_core::scanner::{PhotoEntry, scan_directory};

use super::LumaViewApp;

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

impl LumaViewApp {
    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some((dir, target_file)) = resolve_scan_root(path) else {
            self.show_toast("无法解析目标目录", None, cx);
            return;
        };
        self.start_async_scan(dir, target_file, cx);
    }

    pub fn rescan_current_dir(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir.clone() else {
            return;
        };
        let target_file = self
            .active_entry()
            .map(|entry| entry.path_for_layer(self.state.active_layer).to_path_buf());
        self.start_async_scan(dir, target_file, cx);
    }

    fn start_async_scan(
        &mut self,
        dir: PathBuf,
        target_file: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.current_dir = Some(dir.clone());
        let request_id = self.scan.next_request();
        let pairing = self.config.pairing_enabled;
        let sort = (self.config.sort_key, self.config.sort_order);

        let job = cx.background_spawn(async move { scan_directory(&dir, pairing, sort) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| {
                if !app.scan.is_current(request_id) {
                    return;
                }
                app.scan.scanning = false;
                match result {
                    Ok(entries) => {
                        app.clear_thumb_atlas();
                        app.clear_navigation();
                        if entries.is_empty() {
                            app.show_toast("当前目录未找到支持的图片或 RAW 文件", None, cx);
                            cx.notify();
                            return;
                        }
                        let initial_index = find_target_index(&entries, target_file.as_deref());
                        app.state.entries = entries;
                        app.navigate_to(initial_index, false, cx);
                    }
                    Err(err) => {
                        app.show_toast(format!("扫描目录失败: {err}"), None, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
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
}
