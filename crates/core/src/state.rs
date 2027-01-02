//! Viewer navigation, transform algebra, 2-Up compare state, and paired file action resolution.

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::config::{AppConfig, PairedDeletePolicy, PairedDragPolicy, StandaloneRawDragPolicy};
use crate::scanner::{ActiveLayer, PhotoEntry};

pub type GenerationId = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TransformState {
    /// Clockwise 90° turns in `0..4`.
    pub quarter_turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl TransformState {
    pub fn is_identity(&self) -> bool {
        self.quarter_turns % 4 == 0 && !self.flip_h && !self.flip_v
    }

    pub fn rotate_cw(&mut self) {
        self.quarter_turns = (self.quarter_turns + 1) % 4;
    }

    pub fn rotate_ccw(&mut self) {
        self.quarter_turns = (self.quarter_turns + 3) % 4;
    }

    pub fn toggle_flip_h(&mut self) {
        self.flip_h = !self.flip_h;
    }

    pub fn toggle_flip_v(&mut self) {
        self.flip_v = !self.flip_v;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparePane {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareRemovalOutcome {
    KeepBoth {
        reload_left: bool,
        reload_right: bool,
    },
    ExitCompare {
        remaining_index: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompareModeState {
    pub left_index: usize,
    pub right_index: usize,
    pub focused: ComparePane,
}

impl CompareModeState {
    pub fn enter(current_index: usize, total: usize) -> Self {
        let right = if total <= 1 {
            current_index
        } else {
            (current_index + 1) % total
        };
        Self {
            left_index: current_index,
            right_index: right,
            focused: ComparePane::Right,
        }
    }

    pub fn advance_right(&mut self, delta: isize, total: usize) {
        if total <= 1 {
            return;
        }
        let mut next = ((self.right_index as isize + delta).rem_euclid(total as isize)) as usize;
        if next == self.left_index && total > 1 {
            let step = if delta >= 0 { 1 } else { -1 };
            next = ((next as isize + step).rem_euclid(total as isize)) as usize;
        }
        self.right_index = next;
    }

    pub fn swap_panes(&mut self) {
        std::mem::swap(&mut self.left_index, &mut self.right_index);
    }

    pub fn active_index(&self) -> usize {
        match self.focused {
            ComparePane::Left => self.left_index,
            ComparePane::Right => self.right_index,
        }
    }

    /// Reconciles `left_index` and `right_index` after `entries.remove(removed_idx)` yields `new_len`.
    pub fn on_entry_removed(
        &mut self,
        removed_idx: usize,
        new_len: usize,
    ) -> CompareRemovalOutcome {
        if new_len < 2 {
            return CompareRemovalOutcome::ExitCompare { remaining_index: 0 };
        }
        let removed_left = removed_idx == self.left_index;
        let removed_right = removed_idx == self.right_index;

        if self.left_index > removed_idx {
            self.left_index -= 1;
        }
        if self.right_index > removed_idx {
            self.right_index -= 1;
        }

        if removed_left {
            self.left_index = removed_idx.min(new_len - 1);
            if self.left_index == self.right_index {
                self.left_index = (self.right_index + new_len - 1) % new_len;
            }
        }
        if removed_right {
            self.right_index = removed_idx.min(new_len - 1);
            if self.right_index == self.left_index {
                self.right_index = (self.left_index + 1) % new_len;
            }
        }

        CompareRemovalOutcome::KeepBoth {
            reload_left: removed_left,
            reload_right: removed_right,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedDragTarget {
    PhysicalFiles(Vec<PathBuf>),
    ExtractEmbeddedJpgFromRaw(PathBuf),
}

impl ResolvedDragTarget {
    pub fn label(&self) -> String {
        match self {
            ResolvedDragTarget::PhysicalFiles(files) if files.len() == 1 => files[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("文件")
                .to_owned(),
            ResolvedDragTarget::PhysicalFiles(files) => format!("{} 个文件 (RAW+JPG)", files.len()),
            ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw) => {
                let stem = raw.file_stem().and_then(|s| s.to_str()).unwrap_or("preview");
                format!("{stem}.jpg (内嵌预览)")
            }
        }
    }
}

pub fn resolve_drag_targets(
    entry: &PhotoEntry,
    active_layer: ActiveLayer,
    cfg: &AppConfig,
) -> ResolvedDragTarget {
    if entry.is_paired() {
        let raw = entry.raw_path.clone().unwrap();
        let jpg = entry.jpg_path.clone().unwrap();
        return match cfg.paired_drag_policy {
            PairedDragPolicy::PreferRaw => ResolvedDragTarget::PhysicalFiles(vec![raw]),
            PairedDragPolicy::PreferJpg => ResolvedDragTarget::PhysicalFiles(vec![jpg]),
            PairedDragPolicy::BothFiles => ResolvedDragTarget::PhysicalFiles(vec![raw, jpg]),
            PairedDragPolicy::FollowActiveLayer => match active_layer {
                ActiveLayer::CompanionJpg | ActiveLayer::StandaloneRaster => {
                    ResolvedDragTarget::PhysicalFiles(vec![jpg])
                }
                ActiveLayer::RawEmbeddedPreview | ActiveLayer::RawTrueSensor => {
                    ResolvedDragTarget::PhysicalFiles(vec![raw])
                }
            },
        };
    }

    if let Some(raw) = &entry.raw_path {
        return match cfg.standalone_raw_drag_policy {
            StandaloneRawDragPolicy::OriginalRaw => {
                ResolvedDragTarget::PhysicalFiles(vec![raw.clone()])
            }
            StandaloneRawDragPolicy::ExtractEmbeddedJpg => {
                ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw.clone())
            }
        };
    }

    ResolvedDragTarget::PhysicalFiles(vec![entry.primary_path().to_path_buf()])
}

pub fn resolve_delete_targets(
    entry: &PhotoEntry,
    active_layer: ActiveLayer,
    cfg: &AppConfig,
) -> Vec<PathBuf> {
    if entry.is_paired() {
        match cfg.paired_delete_policy {
            PairedDeletePolicy::BothFiles => vec![
                entry.raw_path.clone().unwrap(),
                entry.jpg_path.clone().unwrap(),
            ],
            PairedDeletePolicy::ActiveOnly => {
                vec![entry.path_for_layer(active_layer).to_path_buf()]
            }
        }
    } else {
        vec![entry.primary_path().to_path_buf()]
    }
}

pub fn resolve_open_with_target(
    entry: &PhotoEntry,
    active_layer: ActiveLayer,
    is_pro_editor: bool,
) -> PathBuf {
    if is_pro_editor && let Some(raw) = &entry.raw_path {
        return raw.clone();
    }
    entry.path_for_layer(active_layer).to_path_buf()
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum RenameValidationError {
    #[error("文件名不能为空")]
    Empty,
    #[error("文件名包含非法字符 (\\ / : * ? \" < > |)")]
    IllegalCharacter,
    #[error("文件名不能以句点或空格结尾")]
    TrailingDotOrSpace,
    #[error("不能使用 Windows 保留设备名")]
    ReservedWindowsName,
    #[error("文件名未更改")]
    Unchanged,
}

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
    "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
    "LPT8", "LPT9",
];

pub fn validate_windows_stem(new_stem: &str) -> Result<(), RenameValidationError> {
    if new_stem.is_empty() || new_stem.trim().is_empty() {
        return Err(RenameValidationError::Empty);
    }
    if new_stem.ends_with('.') || new_stem.ends_with(' ') {
        return Err(RenameValidationError::TrailingDotOrSpace);
    }
    for ch in new_stem.chars() {
        if ch.is_control() || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            return Err(RenameValidationError::IllegalCharacter);
        }
    }
    let base = new_stem.split('.').next().unwrap_or(new_stem);
    let upper = base.to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&upper.as_str()) {
        return Err(RenameValidationError::ReservedWindowsName);
    }
    Ok(())
}

pub fn resolve_rename_targets(
    entry: &PhotoEntry,
    new_stem: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, RenameValidationError> {
    validate_windows_stem(new_stem)?;
    if new_stem == entry.stem {
        return Err(RenameValidationError::Unchanged);
    }

    let mut pairs = Vec::new();
    for src in [
        entry.raw_path.as_ref(),
        entry.jpg_path.as_ref(),
        entry.other_path.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let parent = src.parent().unwrap_or_else(|| std::path::Path::new(""));
        let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("");
        let dest = if ext.is_empty() {
            parent.join(new_stem)
        } else {
            parent.join(format!("{new_stem}.{ext}"))
        };
        pairs.push((src.clone(), dest));
    }
    Ok(pairs)
}

/// Controls boundary behavior when navigating past the first or last entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapMode {
    /// Loops from the last entry back to 0 and from 0 back to `total - 1`.
    Wrap,
    /// Clamps cleanly at `0` and `total - 1` without wrapping.
    Clamp,
}

/// Pure boundary resolver for single-image and gallery index navigation.
/// UI callers emit user intent (`direction`) and never duplicate index boundary math.
pub fn resolve_navigation(
    current: usize,
    total: usize,
    direction: isize,
    wrap_mode: WrapMode,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let clamped_cur = current.min(total - 1) as isize;
    let len = total as isize;
    let next = match wrap_mode {
        WrapMode::Wrap => (clamped_cur + direction).rem_euclid(len) as usize,
        WrapMode::Clamp => (clamped_cur + direction).clamp(0, len - 1) as usize,
    };
    Some(next)
}

/// Pure index reconciler after removing `removed_index` from a list, yielding `new_total` items.
pub fn resolve_index_after_removal(
    current: usize,
    removed_index: usize,
    new_total: usize,
) -> Option<usize> {
    if new_total == 0 {
        return None;
    }
    let next = if removed_index < current {
        current.saturating_sub(1)
    } else {
        current
    };
    Some(next.min(new_total - 1))
}

/// Pure initial layer selection rule when focusing an entry (honoring sticky True-RAW mode).
pub fn resolve_entry_layer(entry: &PhotoEntry, sticky_true_raw: bool) -> ActiveLayer {
    if sticky_true_raw && entry.has_raw() {
        ActiveLayer::RawTrueSensor
    } else {
        entry.default_layer()
    }
}

#[derive(Clone, Debug)]
pub struct ViewerState {
    pub entries: Vec<PhotoEntry>,
    pub current_index: usize,
    pub active_layer: ActiveLayer,
    pub generation: GenerationId,
    pub last_direction: isize,
    pub transform: TransformState,
    pub compare: Option<CompareModeState>,
}

impl Default for ViewerState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            current_index: 0,
            active_layer: ActiveLayer::StandaloneRaster,
            generation: 0,
            last_direction: 1,
            transform: TransformState::default(),
            compare: None,
        }
    }
}

impl ViewerState {
    pub fn current_entry(&self) -> Option<&PhotoEntry> {
        self.entries.get(self.current_index)
    }

    /// The selected physical file, which may differ from the pair's primary JPG.
    pub fn current_path(&self) -> Option<&Path> {
        self.current_entry().map(|e| e.path_for_layer(self.active_layer))
    }

    pub fn navigate_to(&mut self, index: usize, sticky_true_raw: bool) -> GenerationId {
        if self.entries.is_empty() {
            return self.generation;
        }
        let clamped = index.min(self.entries.len() - 1);
        if let Some(cmp) = &mut self.compare {
            // A direct jump (filmstrip, Home, End) must also keep the panes distinct.
            if clamped == cmp.left_index {
                return self.generation;
            }
            cmp.right_index = clamped;
        }
        self.last_direction = if clamped >= self.current_index { 1 } else { -1 };
        self.current_index = clamped;
        let entry = &self.entries[clamped];
        self.active_layer = resolve_entry_layer(entry, sticky_true_raw);
        self.generation += 1;
        self.generation
    }

    pub fn step(&mut self, delta: isize, sticky_true_raw: bool) -> Option<GenerationId> {
        if self.entries.is_empty() {
            return None;
        }
        let next = if let Some(cmp) = &mut self.compare {
            cmp.advance_right(delta, self.entries.len());
            cmp.right_index
        } else {
            resolve_navigation(self.current_index, self.entries.len(), delta, WrapMode::Wrap)?
        };
        let generation = self.navigate_to(next, sticky_true_raw);
        // Preserve the user's direction across wraparound for animation and prefetch.
        self.last_direction = if delta >= 0 { 1 } else { -1 };
        Some(generation)
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use crate::scanner::{SortKey, SortOrder, scan_directory};

    #[test]
    fn resolve_navigation_handles_wrap_clamp_empty_and_single_item() {
        assert_eq!(resolve_navigation(0, 0, 1, WrapMode::Wrap), None);
        assert_eq!(resolve_navigation(0, 0, -1, WrapMode::Clamp), None);

        // Single photo stays at 0 in both modes
        assert_eq!(resolve_navigation(0, 1, 1, WrapMode::Wrap), Some(0));
        assert_eq!(resolve_navigation(0, 1, -1, WrapMode::Wrap), Some(0));
        assert_eq!(resolve_navigation(0, 1, 1, WrapMode::Clamp), Some(0));

        // Wrap mode loops cleanly at start & end
        assert_eq!(resolve_navigation(0, 5, -1, WrapMode::Wrap), Some(4));
        assert_eq!(resolve_navigation(4, 5, 1, WrapMode::Wrap), Some(0));
        assert_eq!(resolve_navigation(2, 5, -3, WrapMode::Wrap), Some(4));

        // Clamp mode stops cleanly at boundaries
        assert_eq!(resolve_navigation(0, 5, -1, WrapMode::Clamp), Some(0));
        assert_eq!(resolve_navigation(4, 5, 1, WrapMode::Clamp), Some(4));
        assert_eq!(resolve_navigation(2, 5, 10, WrapMode::Clamp), Some(4));

        // Out-of-bounds stale current index recovers gracefully after filtering
        assert_eq!(resolve_navigation(99, 3, 0, WrapMode::Clamp), Some(2));
    }

    #[test]
    fn resolve_index_after_removal_and_layer_rules_are_deterministic() {
        assert_eq!(resolve_index_after_removal(0, 0, 0), None);
        assert_eq!(resolve_index_after_removal(2, 2, 2), Some(1));
        assert_eq!(resolve_index_after_removal(1, 1, 3), Some(1));
        assert_eq!(resolve_index_after_removal(3, 1, 4), Some(2));

        let unique = std::env::temp_dir().join(format!(
            "lumaview_nav_layer_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unique);
        std::fs::create_dir_all(&unique).unwrap();
        std::fs::write(unique.join("DSC_0001.NEF"), b"raw").unwrap();
        std::fs::write(unique.join("DSC_0001.JPG"), b"jpg").unwrap();
        let entries = scan_directory(&unique, true, (SortKey::Name, SortOrder::Asc)).unwrap();
        let _ = std::fs::remove_dir_all(&unique);

        assert_eq!(entries.len(), 1);
        assert_eq!(resolve_entry_layer(&entries[0], false), ActiveLayer::CompanionJpg);
        assert_eq!(resolve_entry_layer(&entries[0], true), ActiveLayer::RawTrueSensor);
    }
}
