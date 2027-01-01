//! Fast directory scanner with Windows-style natural alphanumeric sorting and RAW+JPG pairing.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::formats::{CameraBrandHint, FormatKind, classify_path, is_jpeg_extension};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActiveLayer {
    CompanionJpg,
    RawEmbeddedPreview,
    RawTrueSensor,
    StandaloneRaster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Size,
    Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SortOrder {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileVersion {
    pub size_bytes: u64,
    pub mtime_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PairVersions {
    raw: FileVersion,
    jpg: FileVersion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoEntry {
    pub stem: String,
    pub raw_path: Option<PathBuf>,
    pub jpg_path: Option<PathBuf>,
    pub other_path: Option<PathBuf>,
    pub primary_ext_label: String,
    pub brand_hint: CameraBrandHint,
    pair_versions: Option<PairVersions>,
    // Aggregate values are used for sorting, never as the paired file identity.
    pub size_bytes: u64,
    pub mtime_secs: u64,
}

impl PhotoEntry {
    /// Read the scan snapshot instead of hitting the filesystem during rendering.
    pub fn version_for_layer(&self, layer: ActiveLayer) -> FileVersion {
        match &self.pair_versions {
            Some(pair)
                if matches!(
                    layer,
                    ActiveLayer::RawEmbeddedPreview | ActiveLayer::RawTrueSensor
                ) =>
            {
                pair.raw
            }
            Some(pair) => pair.jpg,
            None => FileVersion {
                size_bytes: self.size_bytes,
                mtime_secs: self.mtime_secs,
            },
        }
    }

    pub fn is_paired(&self) -> bool {
        self.raw_path.is_some() && self.jpg_path.is_some()
    }

    pub fn has_raw(&self) -> bool {
        self.raw_path.is_some()
    }

    pub fn is_video(&self) -> bool {
        classify_path(self.primary_path()).is_some_and(|info| info.kind == FormatKind::Video)
    }

    pub fn default_layer(&self) -> ActiveLayer {
        if self.jpg_path.is_some() && self.raw_path.is_some() {
            ActiveLayer::CompanionJpg
        } else if self.raw_path.is_some() {
            ActiveLayer::RawEmbeddedPreview
        } else {
            ActiveLayer::StandaloneRaster
        }
    }

    pub fn path_for_layer(&self, layer: ActiveLayer) -> &Path {
        match layer {
            ActiveLayer::CompanionJpg => self
                .jpg_path
                .as_deref()
                .or(self.raw_path.as_deref())
                .or(self.other_path.as_deref())
                .expect("PhotoEntry always holds at least one path"),
            ActiveLayer::RawEmbeddedPreview | ActiveLayer::RawTrueSensor => self
                .raw_path
                .as_deref()
                .or(self.jpg_path.as_deref())
                .or(self.other_path.as_deref())
                .expect("PhotoEntry always holds at least one path"),
            ActiveLayer::StandaloneRaster => self
                .other_path
                .as_deref()
                .or(self.jpg_path.as_deref())
                .or(self.raw_path.as_deref())
                .expect("PhotoEntry always holds at least one path"),
        }
    }

    pub fn primary_path(&self) -> &Path {
        self.path_for_layer(self.default_layer())
    }

    pub fn display_name(&self) -> &str {
        self.primary_path()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.stem)
    }

    pub fn badge_label(&self) -> String {
        if self.is_paired() {
            format!("{}+JPG", self.primary_ext_label)
        } else {
            self.primary_ext_label.clone()
        }
    }

    pub fn matches_path(&self, target: &Path) -> bool {
        let eq = |p: &Path| paths_equal_case_insensitive(p, target);
        self.raw_path.as_deref().is_some_and(eq)
            || self.jpg_path.as_deref().is_some_and(eq)
            || self.other_path.as_deref().is_some_and(eq)
    }

    pub fn cycle_layer(&self, current: ActiveLayer) -> ActiveLayer {
        if self.is_paired() {
            match current {
                ActiveLayer::CompanionJpg => ActiveLayer::RawEmbeddedPreview,
                ActiveLayer::RawEmbeddedPreview => ActiveLayer::RawTrueSensor,
                ActiveLayer::RawTrueSensor | ActiveLayer::StandaloneRaster => {
                    ActiveLayer::CompanionJpg
                }
            }
        } else if self.raw_path.is_some() {
            match current {
                ActiveLayer::RawEmbeddedPreview => ActiveLayer::RawTrueSensor,
                _ => ActiveLayer::RawEmbeddedPreview,
            }
        } else {
            ActiveLayer::StandaloneRaster
        }
    }
}

fn paths_equal_case_insensitive(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

struct ScannedFile {
    path: PathBuf,
    stem: String,
    stem_key: String,
    ext_label: String,
    is_raw: bool,
    is_jpg: bool,
    brand: CameraBrandHint,
    size_bytes: u64,
    mtime_secs: u64,
}

impl ScannedFile {
    fn from_path_and_meta(path: PathBuf, meta: &fs::Metadata) -> Option<Self> {
        if !meta.is_file() {
            return None;
        }
        let info = classify_path(&path)?;
        let stem = path.file_stem()?.to_str()?.to_owned();
        if stem.is_empty() {
            return None;
        }
        let is_jpg = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(is_jpeg_extension);
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        Some(Self {
            path,
            stem_key: stem.to_lowercase(),
            stem,
            ext_label: info.label.to_owned(),
            is_raw: info.kind == FormatKind::CameraRaw,
            is_jpg,
            brand: info.brand,
            size_bytes: meta.len(),
            mtime_secs,
        })
    }

    fn version(&self) -> FileVersion {
        FileVersion {
            size_bytes: self.size_bytes,
            mtime_secs: self.mtime_secs,
        }
    }

    fn into_entry(self) -> PhotoEntry {
        let (raw_path, jpg_path, other_path) = if self.is_raw {
            (Some(self.path), None, None)
        } else if self.is_jpg {
            (None, Some(self.path), None)
        } else {
            (None, None, Some(self.path))
        };
        PhotoEntry {
            stem: self.stem,
            raw_path,
            jpg_path,
            other_path,
            primary_ext_label: self.ext_label,
            brand_hint: self.brand,
            pair_versions: None,
            size_bytes: self.size_bytes,
            mtime_secs: self.mtime_secs,
        }
    }
}

/// Build an immediate single-file `PhotoEntry` with one `stat()` call so large directories
/// can start decoding and displaying the target photo before full directory enumeration finishes.
pub fn single_photo_entry(path: &Path) -> Option<PhotoEntry> {
    let meta = fs::metadata(path).ok()?;
    ScannedFile::from_path_and_meta(path.to_path_buf(), &meta).map(ScannedFile::into_entry)
}

pub fn scan_directory(
    dir: &Path,
    pairing_enabled: bool,
    sort: (SortKey, SortOrder),
) -> io::Result<Vec<PhotoEntry>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if let Some(scanned) = ScannedFile::from_path_and_meta(path, &meta) {
            files.push(scanned);
        }
    }

    let mut entries: Vec<PhotoEntry> = if pairing_enabled {
        let mut raw_by_stem: HashMap<String, ScannedFile> = HashMap::new();
        let mut jpg_by_stem: HashMap<String, ScannedFile> = HashMap::new();
        let mut others: Vec<ScannedFile> = Vec::new();

        for f in files {
            if f.is_raw {
                if let Some(prev) = raw_by_stem.insert(f.stem_key.clone(), f) {
                    others.push(prev);
                }
            } else if f.is_jpg {
                if let Some(prev) = jpg_by_stem.insert(f.stem_key.clone(), f) {
                    others.push(prev);
                }
            } else {
                others.push(f);
            }
        }

        let mut out = Vec::with_capacity(raw_by_stem.len() + jpg_by_stem.len() + others.len());
        for (stem_key, raw_f) in raw_by_stem {
            if let Some(jpg_f) = jpg_by_stem.remove(&stem_key) {
                out.push(PhotoEntry {
                    pair_versions: Some(PairVersions {
                        raw: raw_f.version(),
                        jpg: jpg_f.version(),
                    }),
                    stem: jpg_f.stem,
                    raw_path: Some(raw_f.path),
                    jpg_path: Some(jpg_f.path),
                    other_path: None,
                    primary_ext_label: raw_f.ext_label,
                    brand_hint: raw_f.brand,
                    size_bytes: raw_f.size_bytes + jpg_f.size_bytes,
                    mtime_secs: jpg_f.mtime_secs.max(raw_f.mtime_secs),
                });
            } else {
                out.push(raw_f.into_entry());
            }
        }
        out.extend(
            jpg_by_stem
                .into_values()
                .chain(others)
                .map(ScannedFile::into_entry),
        );
        out
    } else {
        files.into_iter().map(ScannedFile::into_entry).collect()
    };

    sort_entries(&mut entries, sort.0, sort.1);
    Ok(entries)
}

/// Windows Explorer-style case-insensitive natural sorting (e.g., `clip_test.mp4` < `IMG_2.jpg` < `IMG_10.jpg`),
/// breaking identical case-folded ties deterministically by original string order.
fn compare_natural_ci(a: &str, b: &str) -> std::cmp::Ordering {
    let al = a.to_ascii_lowercase();
    let bl = b.to_ascii_lowercase();
    alphanumeric_sort::compare_str(&al, &bl).then_with(|| alphanumeric_sort::compare_str(a, b))
}

pub fn sort_entries(entries: &mut [PhotoEntry], key: SortKey, order: SortOrder) {
    entries.sort_by(|a, b| {
        let ord = match key {
            SortKey::Name => compare_natural_ci(a.display_name(), b.display_name()),
            SortKey::Modified => a
                .mtime_secs
                .cmp(&b.mtime_secs)
                .then_with(|| compare_natural_ci(a.display_name(), b.display_name())),
            SortKey::Size => a
                .size_bytes
                .cmp(&b.size_bytes)
                .then_with(|| compare_natural_ci(a.display_name(), b.display_name())),
            SortKey::Format => a
                .primary_ext_label
                .cmp(&b.primary_ext_label)
                .then_with(|| compare_natural_ci(a.display_name(), b.display_name())),
        };
        match order {
            SortOrder::Asc => ord,
            SortOrder::Desc => ord.reverse(),
        }
    });
}

pub fn find_entry_index(entries: &[PhotoEntry], target: &Path) -> Option<usize> {
    entries.iter().position(|e| e.matches_path(target))
}

/// Lists immediate visible subdirectories of `dir`, sorted naturally by folder name.
pub fn list_subdirectories(dir: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = read_dir
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if !ft.is_dir() {
                return None;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str.starts_with('$') {
                return None;
            }
            Some(entry.path())
        })
        .collect();
    dirs.sort_by(|a, b| {
        let an = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        compare_natural_ci(an, bn)
    });
    dirs
}

#[cfg(test)]
mod tests {
    use super::compare_natural_ci;

    #[test]
    fn natural_sort_is_case_insensitive_like_windows_explorer() {
        let mut names = vec![
            "IMG_0010.jpg",
            "NIK_0486.jpg",
            "clip_test.mp4",
            "IMG_0002.jpg",
            "中文 名称.jpg",
        ];
        names.sort_by(|a, b| compare_natural_ci(a, b));
        assert_eq!(
            names,
            vec![
                "clip_test.mp4",
                "IMG_0002.jpg",
                "IMG_0010.jpg",
                "NIK_0486.jpg",
                "中文 名称.jpg",
            ]
        );
    }
}
