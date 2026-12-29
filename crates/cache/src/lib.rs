//! LumaView four-tier anti-mosaic cache engine orchestrator.

pub mod disk;
pub mod memory;
pub mod scheduler;
pub mod vram;

mod display;
mod thumbnails;

use crate::disk::DiskCache;
use crate::display::DisplayState;
use crate::memory::MemoryCacheStats;
use crate::scheduler::{compute_directional_prefetch_indices, compute_radial_thumbnail_indices};
use crate::thumbnails::ThumbnailState;
use lumaview_codec::{DecodedFrame, analyze::HistogramData, metadata::PhotoMetadata};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolutionTier {
    DisplayProxy(u32),
    FullRes,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub path: PathBuf,
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub tier: ResolutionTier,
    pub true_raw: bool,
}

impl CacheKey {
    pub fn new(
        path: PathBuf,
        mtime_secs: u64,
        size_bytes: u64,
        tier: ResolutionTier,
        true_raw: bool,
    ) -> Self {
        Self {
            path,
            mtime_secs,
            size_bytes,
            tier,
            true_raw,
        }
    }
}

/// Shared by the RAM cache, event queue and both inspector panes.
#[derive(Debug, Default)]
pub struct PhotoAnalysis {
    pub metadata: PhotoMetadata,
    pub histogram: HistogramData,
    pub sharpness: f32,
}

#[derive(Clone, Debug)]
pub enum CacheEvent {
    DisplayReady {
        index: usize,
        generation: u64,
        tier: ResolutionTier,
        path: PathBuf,
        true_raw: bool,
        frame: Arc<DecodedFrame>,
    },
    ThumbnailInvalidated {
        path: PathBuf,
    },
    ThumbnailReady {
        path: PathBuf,
        frame: Arc<DecodedFrame>,
    },
    MetadataReady {
        path: PathBuf,
        analysis: Arc<PhotoAnalysis>,
    },
    DecodeFailed {
        index: usize,
        generation: u64,
        tier: ResolutionTier,
        path: PathBuf,
        error: String,
        missing_hevc_codec: bool,
    },
}

pub struct CacheEngine {
    display: Arc<Mutex<DisplayState>>,
    thumbnails: Arc<Mutex<ThumbnailState>>,
    disk: Option<Arc<DiskCache>>,
    tx: mpsc::Sender<CacheEvent>,
    rx: Mutex<mpsc::Receiver<CacheEvent>>,
    active_pool: rayon::ThreadPool,
    prefetch_pool: rayon::ThreadPool,
    thumb_pool: Arc<rayon::ThreadPool>,
    preview_pool: rayon::ThreadPool,
    prefetch_ahead: usize,
    prefetch_behind: usize,
}

impl CacheEngine {
    pub fn new(
        disk_db_path: PathBuf,
        ram_budget_bytes: usize,
        disk_budget_bytes: u64,
    ) -> Result<Self, String> {
        let disk = DiskCache::open(&disk_db_path, disk_budget_bytes)
            .ok()
            .map(Arc::new);
        let (tx, rx) = mpsc::channel();
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let active_threads = (cpus / 2).clamp(2, 4);
        let prefetch_threads = (cpus.saturating_sub(2)).clamp(2, 6);
        let thumb_threads = (cpus / 3).clamp(1, 2);

        let active_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(active_threads)
            .thread_name(|i| format!("lumaview-active-{i}"))
            .build()
            .map_err(|e| e.to_string())?;
        let prefetch_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(prefetch_threads)
            .thread_name(|i| format!("lumaview-prefetch-{i}"))
            .build()
            .map_err(|e| e.to_string())?;
        let thumb_pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(thumb_threads)
                .thread_name(|i| format!("lumaview-thumb-{i}"))
                .build()
                .map_err(|e| e.to_string())?,
        );

        // Two fast preview threads ensure a cold active photo's thumbnail never stalls
        // behind the filmstrip, EXIF extraction, or L3 disk commits.
        let preview_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .thread_name(|i| format!("lumaview-preview-{i}"))
            .build()
            .map_err(|e| e.to_string())?;
        if let Some(cache) = &disk {
            let weak = Arc::downgrade(cache);
            std::thread::Builder::new()
                .name("lumaview-expiry".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                        let Some(cache) = weak.upgrade() else { break };
                        if let Err(err) = cache.prune_expired() {
                            log::warn!("L3 cleanup failed: {err}");
                        }
                    }
                })
                .map_err(|err| err.to_string())?;
        }
        Ok(Self {
            preview_pool,
            display: Arc::new(Mutex::new(DisplayState::new(ram_budget_bytes))),
            thumbnails: Arc::new(Mutex::new(ThumbnailState::default())),
            disk,
            tx,
            rx: Mutex::new(rx),
            active_pool,
            prefetch_pool,
            thumb_pool,
            prefetch_ahead: 10,
            prefetch_behind: 3,
        })
    }

    pub fn set_monitor_icc(&self, icc: Option<Vec<u8>>) {
        self.display.lock().monitor_icc = icc.map(Arc::from);
    }

    pub fn set_ram_budget_bytes(&self, bytes: usize) {
        self.display.lock().memory.set_budget_bytes(bytes);
    }

    pub fn set_prefetch_window(&mut self, ahead: usize, behind: usize) {
        self.prefetch_ahead = ahead.clamp(2, 24);
        self.prefetch_behind = behind.clamp(1, 8);
    }

    pub fn memory_stats(&self) -> MemoryCacheStats {
        self.display.lock().memory.stats()
    }

    pub fn disk_entry_count(&self) -> u64 {
        self.disk.as_ref().map(|d| d.entry_count()).unwrap_or(0)
    }

    pub fn clear_disk_cache(&self) -> Result<(), String> {
        if let Some(disk) = &self.disk {
            disk.clear()?;
        } else {
            return Err("磁盘缓存不可用".into());
        }
        Ok(())
    }

    pub fn get_cached_display(&self, key: &CacheKey) -> Option<Arc<DecodedFrame>> {
        self.display.lock().memory.get(key)
    }

    pub fn get_thumbnail(&self, path: &PathBuf) -> Option<Arc<DecodedFrame>> {
        self.thumbnails.lock().get_thumbnail(path)
    }

    pub fn get_metadata(&self, path: &PathBuf) -> Option<Arc<PhotoAnalysis>> {
        self.thumbnails.lock().get_metadata(path)
    }

    pub fn poll_ready_events(&self) -> Vec<CacheEvent> {
        let rx = self.rx.lock();
        let mut out: Vec<_> = rx.try_iter().collect();
        if !out.is_empty() {
            // A cache hit can become stale while waiting for the next UI tick.
            let current = self.display.lock().generation();
            out.retain(|event| match event {
                CacheEvent::DisplayReady { generation, .. }
                | CacheEvent::DecodeFailed { generation, .. } => *generation == current,
                _ => true,
            });
        }
        out
    }

    /// Primary navigation entry point: updates generation guard, serves L2 hit or schedules high-priority decode,
    /// triggers direction-biased background prefetch (+10 / -3), and triggers radial filmstrip thumbnail filling.
    pub fn update_navigation(
        &self,
        index: usize,
        direction: isize,
        entries: &[PhotoEntry],
        generation: u64,
        max_edge: u32,
        true_raw: bool,
    ) {
        if entries.is_empty() || index >= entries.len() {
            return;
        }
        if !self.display.lock().advance(generation) {
            return;
        }
        self.thumbnails.lock().advance(generation);
        let active = &entries[index];
        let true_raw = true_raw && active.has_raw();
        let active_layer = if true_raw {
            ActiveLayer::RawTrueSensor
        } else {
            active.default_layer()
        };
        let version = active.version_for_layer(active_layer);
        let active_path = active.path_for_layer(active_layer).to_path_buf();
        let active_key = CacheKey::new(
            active_path.clone(),
            version.mtime_secs,
            version.size_bytes,
            ResolutionTier::from_edge(max_edge),
            true_raw,
        );
        self.schedule_display_decode(index, generation, active_key, true);

        // 2. Active metadata + histogram
        self.schedule_metadata_and_thumb(active_path, version.size_bytes, version.mtime_secs, true);

        // 3. Medium-priority direction-biased prefetch
        let neighbors = compute_directional_prefetch_indices(
            index,
            direction,
            entries.len(),
            self.prefetch_ahead,
            self.prefetch_behind,
        );
        for n_idx in neighbors {
            let entry = &entries[n_idx];
            let version = entry.version_for_layer(entry.default_layer());
            let p = entry.primary_path().to_path_buf();
            let k = CacheKey::new(
                p,
                version.mtime_secs,
                version.size_bytes,
                ResolutionTier::from_edge(max_edge),
                false,
            );
            self.schedule_display_decode(n_idx, generation, k, false);
        }

        // 4. Low-priority radial thumbnails for filmstrip
        let radial = compute_radial_thumbnail_indices(index, entries.len(), 64);
        for r_idx in radial {
            let entry = &entries[r_idx];
            let version = entry.version_for_layer(entry.default_layer());
            let p = entry.primary_path().to_path_buf();
            self.schedule_metadata_and_thumb(p, version.size_bytes, version.mtime_secs, false);
        }
    }

    /// Explicitly request a specific path/layer (e.g., Layer toggle, FullRes ROI decode, or 2-Up left pane).
    #[allow(clippy::too_many_arguments)]
    pub fn request_layer(
        &self,
        index: usize,
        generation: u64,
        path: PathBuf,
        mtime_secs: u64,
        size_bytes: u64,
        max_edge: u32,
        true_raw: bool,
    ) {
        if !self.display.lock().advance(generation) {
            return;
        }
        self.thumbnails.lock().advance(generation);
        let tier = ResolutionTier::from_edge(max_edge);
        if tier != ResolutionTier::FullRes {
            self.schedule_metadata_and_thumb(path.clone(), size_bytes, mtime_secs, true);
        }
        let key = CacheKey::new(path, mtime_secs, size_bytes, tier, true_raw);
        self.schedule_display_decode(index, generation, key, true);
    }
}
