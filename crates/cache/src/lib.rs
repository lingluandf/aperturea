//! LumaView four-tier anti-mosaic cache engine orchestrator.

pub mod disk;
pub mod memory;
pub mod scheduler;
pub mod vram;

mod display;
mod thumbnails;

use crate::disk::{DiskCache, PendingDiskWrite};
use crate::display::DisplayState;
use crate::memory::MemoryCacheStats;
use crate::scheduler::{
    compute_directional_prefetch_indices, compute_directional_thumbnail_indices,
    compute_radial_thumbnail_indices,
};
use crate::thumbnails::ThumbnailState;
use lumaview_codec::{DecodedFrame, analyze::HistogramData, metadata::PhotoMetadata};
use lumaview_adjust::{AdjustmentFingerprint, AdjustmentParams};
use lumaview_core::formats::{FormatKind, classify_path};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn is_video_path(path: &Path) -> bool {
    classify_path(path).is_some_and(|info| info.kind == FormatKind::Video)
}

// Directional prefetch is intentionally bounded. The active direction receives the
// larger share, while the opposite side keeps a small safety window for a quick reversal.
const MAX_DIRECTIONAL_AHEAD: usize = 12;
const MAX_DIRECTIONAL_BEHIND: usize = 3;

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
    /// Non-identity adjustment fingerprints live in a separate cache namespace.
    /// Keeping this in the key prevents adjusted previews from replacing source frames.
    pub adjustment: AdjustmentFingerprint,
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
            adjustment: AdjustmentFingerprint::IDENTITY,
        }
    }

    pub fn with_adjustment(mut self, fingerprint: AdjustmentFingerprint) -> Self {
        self.adjustment = fingerprint;
        self
    }

    pub fn is_adjusted(&self) -> bool {
        !self.adjustment.is_identity()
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
    GalleryThumbnailReady {
        path: PathBuf,
        tier: u32,
        frame: Arc<DecodedFrame>,
    },
    GalleryThumbnailFailed {
        path: PathBuf,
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
    disk_write_tx: Option<mpsc::SyncSender<PendingDiskWrite>>,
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
        // Keep total background decoder threads <= logical core count so rapid scrubbing
        // never starves the 120Hz GPUI/D3D11 UI thread or foreground preview decoders.
        let active_threads = 2usize;
        let prefetch_threads = (cpus / 4).clamp(1, 2);
        let thumb_threads = (cpus / 3).clamp(2, 4);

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

        // Dedicated batched L3 disk writer: drains up to 32 encoded thumbnails per single
        // `redb` transaction (or after 250ms idle) so `thumb_pool` never blocks on NTFS fsync.
        let disk_write_tx = if let Some(cache) = &disk {
            let (w_tx, w_rx) = mpsc::sync_channel::<PendingDiskWrite>(512);
            let weak_writer = Arc::downgrade(cache);
            std::thread::Builder::new()
                .name("lumaview-disk-writer".into())
                .spawn(move || {
                    const MAX_BATCH: usize = 32;
                    let mut batch = Vec::with_capacity(MAX_BATCH);
                    while let Ok(first) = w_rx.recv() {
                        batch.push(first);
                        let deadline = Instant::now() + Duration::from_millis(250);
                        while batch.len() < MAX_BATCH {
                            let rem = deadline.saturating_duration_since(Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            match w_rx.recv_timeout(rem) {
                                Ok(item) => batch.push(item),
                                Err(mpsc::RecvTimeoutError::Timeout) => break,
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        let Some(cache) = weak_writer.upgrade() else {
                            break;
                        };
                        if let Err(err) = cache.put_batch_if_current(&batch) {
                            log::warn!("L3 batch commit failed: {err}");
                        }
                        batch.clear();
                    }
                })
                .map_err(|err| err.to_string())?;

            let weak = Arc::downgrade(cache);
            std::thread::Builder::new()
                .name("lumaview-expiry".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_secs(60));
                        let Some(cache) = weak.upgrade() else { break };
                        if let Err(err) = cache.prune_expired() {
                            log::warn!("L3 cleanup failed: {err}");
                        }
                    }
                })
                .map_err(|err| err.to_string())?;
            Some(w_tx)
        } else {
            None
        };
        Ok(Self {
            preview_pool,
            display: Arc::new(Mutex::new(DisplayState::new(ram_budget_bytes))),
            thumbnails: Arc::new(Mutex::new(ThumbnailState::default())),
            disk,
            disk_write_tx,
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
        self.prefetch_ahead = ahead.clamp(2, MAX_DIRECTIONAL_AHEAD);
        self.prefetch_behind = behind.clamp(1, MAX_DIRECTIONAL_BEHIND);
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

    /// Inserts a rendered adjustment result into the same byte-budgeted L2 cache.
    /// The adjustment fingerprint is part of the key, so source and adjusted frames never collide.
    pub fn put_adjusted_frame(&self, key: CacheKey, frame: Arc<DecodedFrame>) {
        if !key.is_adjusted() {
            return;
        }
        self.display.lock().memory.insert(key, frame);
    }

    pub fn get_adjusted_frame(&self, key: &CacheKey) -> Option<Arc<DecodedFrame>> {
        if !key.is_adjusted() {
            return None;
        }
        self.display.lock().memory.get(key)
    }

    pub fn get_adjustment_params(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
    ) -> Result<Option<AdjustmentParams>, String> {
        self.disk
            .as_ref()
            .map(|disk| disk.get_adjustment_params(path, size_bytes, mtime_secs))
            .unwrap_or(Ok(None))
    }

    pub fn put_adjustment_params(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
        params: &AdjustmentParams,
    ) -> Result<(), String> {
        self.disk
            .as_ref()
            .ok_or_else(|| "磁盘缓存不可用".to_string())?
            .put_adjustment_params(path, size_bytes, mtime_secs, params)
    }

    pub fn get_thumbnail(&self, path: &Path) -> Option<Arc<DecodedFrame>> {
        self.thumbnails.lock().get_thumbnail(path)
    }

    pub fn get_thumbnail_for_tier(
        &self,
        path: &Path,
        desired_tier: u32,
    ) -> (Option<(u32, Arc<DecodedFrame>)>, bool) {
        self.thumbnails
            .lock()
            .get_thumbnail_for_tier(path, desired_tier)
    }

    pub fn get_cached_aspect_ratio(&self, path: &Path) -> Option<f32> {
        self.thumbnails.lock().get_aspect_ratio(path)
    }

    pub fn thumb_ram_bytes(&self) -> usize {
        self.thumbnails.lock().thumb_ram_bytes()
    }

    pub fn gallery_pending_count(&self) -> usize {
        self.thumbnails.lock().thumb_pending_count()
    }

    /// Schedules visible + direction-biased prefetch gallery thumbnails at the target tier
    /// (`128`, `256`, or `512`), cancelling stale jobs from previous scroll windows before disk I/O.
    pub fn schedule_gallery_window(
        &self,
        gallery_generation: u64,
        visible: &[(&PhotoEntry, u32)],
        prefetch: &[(&PhotoEntry, u32)],
    ) {
        self.thumbnails.lock().advance_gallery(gallery_generation);
        for &(entry, tier) in visible {
            let layer = entry.default_layer();
            let version = entry.version_for_layer(layer);
            let path = entry.primary_path().to_path_buf();
            self.schedule_gallery_thumb(
                path,
                version.size_bytes,
                version.mtime_secs,
                tier,
                gallery_generation,
                true,
            );
        }
        for &(entry, tier) in prefetch {
            let layer = entry.default_layer();
            let version = entry.version_for_layer(layer);
            let path = entry.primary_path().to_path_buf();
            self.schedule_gallery_thumb(
                path,
                version.size_bytes,
                version.mtime_secs,
                tier,
                gallery_generation,
                false,
            );
        }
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
    /// triggers direction-biased background prefetch (+10 / -3), and triggers directional/radial thumbnail filling.
    pub fn update_navigation(
        &self,
        index: usize,
        direction: isize,
        entries: &[PhotoEntry],
        generation: u64,
        max_edge: u32,
        true_raw: bool,
    ) {
        self.update_navigation_with_mode(
            index,
            direction,
            entries,
            generation,
            max_edge,
            true_raw,
            false,
        );
    }

    /// Navigation entry point supporting rapid-scrub throttling: when `defer_heavy_prefetch` is
    /// true (arrow key held down rapidly), schedules only the active display + active thumbnail +
    /// fast ahead-biased RAM thumbnails (`+1..+12`) and defers heavy `+10/-3` HD prefetch until
    /// scrubbing settles, preventing CPU saturation and black-screen starvation.
    #[allow(clippy::too_many_arguments)]
    pub fn update_navigation_with_mode(
        &self,
        index: usize,
        direction: isize,
        entries: &[PhotoEntry],
        generation: u64,
        max_edge: u32,
        true_raw: bool,
        defer_heavy_prefetch: bool,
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
        if !is_video_path(&active_path) {
            let active_key = CacheKey::new(
                active_path.clone(),
                version.mtime_secs,
                version.size_bytes,
                ResolutionTier::from_edge(max_edge),
                true_raw,
            );
            self.schedule_display_decode(index, generation, active_key, true);
        }

        // 2. Active metadata + fast foreground thumbnail preview (for both photos and video first-frames)
        self.schedule_metadata_and_thumb(active_path, version.size_bytes, version.mtime_secs, true);

        if defer_heavy_prefetch {
            // While scrubbing rapidly, pre-warm fast ahead thumbnails in scroll direction so
            // upcoming photos already have 0ms thumbnails in RAM without saturating CPU with HD decodes.
            let ahead_thumbs = compute_directional_thumbnail_indices(
                index,
                direction,
                entries.len(),
                MAX_DIRECTIONAL_AHEAD,
                2,
            );
            for r_idx in ahead_thumbs {
                let entry = &entries[r_idx];
                let version = entry.version_for_layer(entry.default_layer());
                let p = entry.primary_path().to_path_buf();
                self.schedule_metadata_and_thumb(p, version.size_bytes, version.mtime_secs, false);
            }
            return;
        }

        self.schedule_deferred_prefetch(index, direction, entries, generation, max_edge);
    }

    /// Triggers full directional HD display prefetch (`+10/-3`) and directional+radial filmstrip
    /// thumbnail pre-warming once rapid scrubbing settles.
    pub fn schedule_deferred_prefetch(
        &self,
        index: usize,
        direction: isize,
        entries: &[PhotoEntry],
        generation: u64,
        max_edge: u32,
    ) {
        if entries.is_empty() || index >= entries.len() {
            return;
        }
        if self.display.lock().generation() != generation {
            return;
        }
        // 3. Medium-priority direction-biased HD display prefetch
        let neighbors = compute_directional_prefetch_indices(
            index,
            direction,
            entries.len(),
            self.prefetch_ahead,
            self.prefetch_behind,
        );
        for n_idx in neighbors {
            let entry = &entries[n_idx];
            let p = entry.primary_path().to_path_buf();
            // Video frames have their own bounded streaming session and must never evict or
            // compete with image L2 DisplayProxy frames during directional photo prefetch.
            if is_video_path(&p) {
                continue;
            }
            let version = entry.version_for_layer(entry.default_layer());
            let k = CacheKey::new(
                p,
                version.mtime_secs,
                version.size_bytes,
                ResolutionTier::from_edge(max_edge),
                false,
            );
            self.schedule_display_decode(n_idx, generation, k, false);
        }

        // 4. Ahead-biased + radial thumbnails for instant zero-black-screen scrubbing & filmstrip
        let ahead_thumbs = compute_directional_thumbnail_indices(
            index,
            direction,
            entries.len(),
            MAX_DIRECTIONAL_AHEAD,
            MAX_DIRECTIONAL_BEHIND,
        );
        for r_idx in ahead_thumbs {
            let entry = &entries[r_idx];
            let version = entry.version_for_layer(entry.default_layer());
            let p = entry.primary_path().to_path_buf();
            self.schedule_metadata_and_thumb(p, version.size_bytes, version.mtime_secs, false);
        }
        let radial = compute_radial_thumbnail_indices(index, entries.len(), 48);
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
