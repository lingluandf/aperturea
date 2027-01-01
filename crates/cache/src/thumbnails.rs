//! Path-versioned multi-tier thumbnail (128 / 256 / 512px), EXIF and analysis pipeline.
//! Decoding and disk access happen outside the RAM state lock, and decoded thumbnail frames
//! live in a byte-budgeted LRU (default 256 MiB) so large-card gallery browsing stays bounded.
use crate::{CacheEngine, CacheEvent, PhotoAnalysis, disk::{DiskCache, PendingDiskWrite}};
use lumaview_codec::analyze::{compute_histogram, compute_sharpness_score};
use lumaview_codec::metadata::extract_metadata;
use lumaview_codec::raster::{decode_jpeg_bytes_bgra, decode_thumbnail};
use lumaview_codec::{DecodeSource, DecodedFrame};
use lumaview_core::gallery_layout::THUMB_TIERS;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

const EDGE: u32 = 256;
pub const DEFAULT_THUMB_RAM_BUDGET_BYTES: usize = 256 * 1024 * 1024;
const MAX_METADATA_RAM: usize = 2048;
type Analysis = Arc<PhotoAnalysis>;

pub(crate) fn normalize_thumb_tier(edge: u32) -> u32 {
    for &tier in &THUMB_TIERS {
        if edge <= tier {
            return tier;
        }
    }
    *THUMB_TIERS.last().unwrap()
}

fn frame_ram_bytes(frame: &DecodedFrame) -> usize {
    frame.bgra_pixels.len().max(4096)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version {
    size: u64,
    mtime: u64,
}

struct Pending {
    generation: u64,
    started: bool,
    version: Version,
    notify: bool,
    id: u64,
}

struct GalleryPending {
    generation: u64,
    started: bool,
    version: Version,
    id: u64,
}

pub(super) struct ThumbnailState {
    frames: ByteBoundedLruMap<(PathBuf, u32), (Version, Arc<DecodedFrame>)>,
    metadata: BoundedLruMap<PathBuf, (Version, Analysis)>,
    pending: HashMap<PathBuf, Pending>,
    gallery_pending: HashMap<(PathBuf, u32), GalleryPending>,
    next_id: u64,
    generation: u64,
    gallery_generation: u64,
}

impl Default for ThumbnailState {
    fn default() -> Self {
        Self::with_budget_bytes(DEFAULT_THUMB_RAM_BUDGET_BYTES)
    }
}

enum Request {
    Queue(u64),
    Cached(Analysis),
    Skip,
}

impl ThumbnailState {
    pub(super) fn with_budget_bytes(budget_bytes: usize) -> Self {
        Self {
            frames: ByteBoundedLruMap::new(budget_bytes),
            metadata: BoundedLruMap::new(MAX_METADATA_RAM),
            pending: HashMap::new(),
            gallery_pending: HashMap::new(),
            next_id: 0,
            generation: 0,
            gallery_generation: 0,
        }
    }

    pub(super) fn advance(&mut self, generation: u64) {
        self.generation = self.generation.max(generation);
    }

    pub(super) fn advance_gallery(&mut self, generation: u64) {
        self.gallery_generation = self.gallery_generation.max(generation);
    }

    pub(super) fn is_gallery_current(&self, generation: u64) -> bool {
        self.gallery_generation == generation
    }

    pub(super) fn thumb_ram_bytes(&self) -> usize {
        self.frames.used_bytes()
    }

    pub(super) fn thumb_pending_count(&self) -> usize {
        self.gallery_pending.len()
    }

    fn invalidate_replaced(&mut self, path: &Path, version: Version) -> bool {
        let mut changed = self
            .metadata
            .map
            .get(path)
            .is_some_and(|(old, _)| *old != version);
        for &tier in &THUMB_TIERS {
            let key = (path.to_path_buf(), tier);
            if self
                .frames
                .map
                .get(&key)
                .is_some_and(|((old, _), _)| *old != version)
            {
                changed = true;
            }
        }
        if changed {
            for &tier in &THUMB_TIERS {
                self.frames.remove(&(path.to_path_buf(), tier));
                self.gallery_pending.remove(&(path.to_path_buf(), tier));
            }
            self.metadata.remove(&path.to_path_buf());
        }
        changed
    }

    /// Returns the highest-resolution cached thumbnail currently in RAM for `path`.
    pub fn get_thumbnail(&mut self, path: &Path) -> Option<Arc<DecodedFrame>> {
        for &tier in THUMB_TIERS.iter().rev() {
            let key = (path.to_path_buf(), tier);
            if let Some((_, frame)) = self.frames.get(&key) {
                return Some(frame);
            }
        }
        None
    }

    /// Returns `(best_available_frame, satisfied)` for a desired thumbnail edge tier:
    /// - If a cached tier `>= desired_tier` exists, returns `(Some((tier, frame)), true)`.
    /// - If only a lower tier exists, returns `(Some((tier, frame)), false)` so the UI can
    ///   render an instant low-res preview while upgrading cleanly in the background.
    pub fn get_thumbnail_for_tier(
        &mut self,
        path: &Path,
        desired_tier: u32,
    ) -> (Option<(u32, Arc<DecodedFrame>)>, bool) {
        let target = normalize_thumb_tier(desired_tier);
        // Prefer exact match first, then higher tiers
        for &tier in &THUMB_TIERS {
            if tier >= target {
                let key = (path.to_path_buf(), tier);
                if let Some((_, frame)) = self.frames.get(&key) {
                    return (Some((tier, frame)), true);
                }
            }
        }
        // Fallback to highest available lower tier for instant non-blank rendering
        for &tier in THUMB_TIERS.iter().rev() {
            if tier < target {
                let key = (path.to_path_buf(), tier);
                if let Some((_, frame)) = self.frames.get(&key) {
                    return (Some((tier, frame)), false);
                }
            }
        }
        (None, false)
    }

    /// Returns cached display aspect ratio (`width / height`) if any thumbnail tier is in RAM.
    pub fn get_aspect_ratio(&self, path: &Path) -> Option<f32> {
        for &tier in THUMB_TIERS.iter().rev() {
            let key = (path.to_path_buf(), tier);
            if let Some(((_, frame), _)) = self.frames.map.get(&key) {
                let (w, h) = if frame.orig_width > 0 && frame.orig_height > 0 {
                    (frame.orig_width as f32, frame.orig_height as f32)
                } else {
                    (frame.width.max(1) as f32, frame.height.max(1) as f32)
                };
                if h > 0.0 {
                    return Some((w / h).clamp(0.25, 4.0));
                }
            }
        }
        None
    }

    pub fn get_metadata(&mut self, path: &PathBuf) -> Option<Analysis> {
        self.metadata.get(path).map(|(_, data)| data)
    }

    fn has_version_at_least(&self, path: &Path, version: Version, min_tier: u32) -> bool {
        let target = normalize_thumb_tier(min_tier);
        THUMB_TIERS.iter().any(|&tier| {
            tier >= target
                && self
                    .frames
                    .map
                    .get(&(path.to_path_buf(), tier))
                    .is_some_and(|((v, _), _)| *v == version)
        })
    }

    fn request(&mut self, path: &PathBuf, version: Version, notify: bool) -> Request {
        if let Some(job) = self.pending.get_mut(path) {
            if job.version == version {
                job.generation = self.generation;
                // Navigating to a prefetched thumbnail must also deliver its metadata.
                let promote = notify && !job.notify && !job.started;
                job.notify |= notify;
                if promote {
                    return Request::Queue(job.id);
                }
                return Request::Skip;
            }
            self.pending.remove(path);
        }
        if self.has_version_at_least(path, version, EDGE) {
            if !notify {
                return Request::Skip;
            }
            if let Some((v, data)) = self.metadata.get(path)
                && v == version
            {
                return Request::Cached(data);
            }
        }
        self.next_id += 1;
        self.pending.insert(
            path.clone(),
            Pending {
                generation: self.generation,
                started: false,
                version,
                notify,
                id: self.next_id,
            },
        );
        Request::Queue(self.next_id)
    }

    fn claim(&mut self, path: &Path, id: u64) -> bool {
        let Some(job) = self.pending.get_mut(path) else {
            return false;
        };
        if job.id != id || job.started {
            return false;
        }
        // Discard queued work from far-away album windows before touching disk.
        if job.generation != self.generation {
            self.pending.remove(path);
            return false;
        }
        job.started = true;
        true
    }

    fn finish(
        &mut self,
        path: &PathBuf,
        id: u64,
        frame: Option<&Arc<DecodedFrame>>,
        data: &Analysis,
    ) -> Option<bool> {
        if self.pending.get(path)?.id != id {
            return None;
        }
        let job = self.pending.remove(path)?;
        if let Some(frame) = frame {
            let bytes = frame_ram_bytes(frame);
            self.frames
                .insert((path.clone(), EDGE), (job.version, Arc::clone(frame)), bytes);
        }
        self.metadata
            .insert(path.clone(), (job.version, data.clone()));
        Some(job.notify)
    }

    fn request_gallery(&mut self, path: &Path, tier: u32, version: Version) -> Option<u64> {
        let tier = normalize_thumb_tier(tier);
        if self.has_version_at_least(path, version, tier) {
            return None;
        }
        let key = (path.to_path_buf(), tier);
        if let Some(job) = self.gallery_pending.get_mut(&key) {
            if job.version == version {
                job.generation = self.gallery_generation;
                return None;
            }
            self.gallery_pending.remove(&key);
        }
        self.next_id += 1;
        let id = self.next_id;
        self.gallery_pending.insert(
            key,
            GalleryPending {
                generation: self.gallery_generation,
                started: false,
                version,
                id,
            },
        );
        Some(id)
    }

    fn claim_gallery(&mut self, path: &Path, tier: u32, id: u64) -> bool {
        let key = (path.to_path_buf(), tier);
        let Some(job) = self.gallery_pending.get_mut(&key) else {
            return false;
        };
        if job.id != id || job.started {
            return false;
        }
        if job.generation != self.gallery_generation {
            self.gallery_pending.remove(&key);
            return false;
        }
        job.started = true;
        true
    }

    fn finish_gallery(
        &mut self,
        path: &Path,
        tier: u32,
        id: u64,
        frame: Option<&Arc<DecodedFrame>>,
    ) -> bool {
        let key = (path.to_path_buf(), tier);
        let Some(existing) = self.gallery_pending.get(&key) else {
            return false;
        };
        if existing.id != id {
            return false;
        }
        let job = self.gallery_pending.remove(&key).unwrap();
        if let Some(frame) = frame {
            let bytes = frame_ram_bytes(frame);
            self.frames
                .insert(key, (job.version, Arc::clone(frame)), bytes);
        }
        true
    }
}

impl CacheEngine {
    pub(super) fn schedule_metadata_and_thumb(
        &self,
        path: PathBuf,
        size: u64,
        mtime: u64,
        notify: bool,
    ) {
        let version = Version { size, mtime };
        let epoch = self.disk.as_ref().map_or(0, |disk| disk.epoch());
        let request = {
            let mut state = self.thumbnails.lock();
            if state.invalidate_replaced(&path, version) {
                let _ = self
                    .tx
                    .send(CacheEvent::ThumbnailInvalidated { path: path.clone() });
            }
            state.request(&path, version, notify)
        };
        let id = match request {
            Request::Skip => return,
            Request::Cached(analysis) => {
                if let Some(disk) = self.disk.clone() {
                    let file = path.clone();
                    self.thumb_pool.spawn(move || {
                        disk.touch(&file, size, mtime);
                    });
                }
                let _ = self.tx.send(CacheEvent::MetadataReady { path, analysis });
                return;
            }
            Request::Queue(id) => id,
        };
        let state = Arc::clone(&self.thumbnails);
        let disk = self.disk.clone();
        let disk_write_tx = self.disk_write_tx.clone();
        let tx = self.tx.clone();
        if notify {
            // Foreground active photo: keep `preview_pool` strictly for ultra-fast lock-free
            // L3 read or reduced-IDCT thumbnail decode + immediate `ThumbnailReady` publish,
            // then hand off EXIF/histogram/sharpness/batched-disk-enqueue directly to `thumb_pool`
            // so rapid scrubbing can NEVER starve previews behind disk fsync writes.
            let thumb_pool = Arc::clone(&self.thumb_pool);
            self.preview_pool.spawn(move || {
                if !state.lock().claim(&path, id) {
                    return;
                }
                let outcome = load_fast_preview(&path, version, disk.as_deref(), |frame| {
                    let mut guard = state.lock();
                    if guard.pending.get(&path).is_some_and(|job| job.id == id) {
                        let bytes = frame_ram_bytes(&frame);
                        guard.frames.insert(
                            (path.clone(), EDGE),
                            (version, Arc::clone(&frame)),
                            bytes,
                        );
                        let _ = tx.send(CacheEvent::ThumbnailReady {
                            path: path.clone(),
                            frame,
                        });
                    }
                });
                thumb_pool.spawn(move || match outcome {
                    PreviewResult::DiskHit {
                        analysis,
                        needs_touch,
                    } => {
                        if needs_touch && let Some(d) = disk.as_deref() {
                            d.touch(&path, version.size, version.mtime);
                        }
                        let mut guard = state.lock();
                        if let Some(should_notify) = guard.finish(&path, id, None, &analysis)
                            && should_notify
                        {
                            let _ = tx.send(CacheEvent::MetadataReady { path, analysis });
                        }
                    }
                    PreviewResult::Decoded(frame) => {
                        let data = finalize_decoded(
                            &path,
                            version,
                            frame.as_deref(),
                            disk.as_deref(),
                            disk_write_tx.as_ref(),
                            epoch,
                        );
                        let mut guard = state.lock();
                        if let Some(should_notify) = guard.finish(&path, id, None, &data)
                            && should_notify
                        {
                            let _ = tx.send(CacheEvent::MetadataReady {
                                path,
                                analysis: data,
                            });
                        }
                    }
                });
            });
        } else {
            self.thumb_pool.spawn(move || {
                if !state.lock().claim(&path, id) {
                    return;
                }
                let (_, data) = load_with_writer(
                    &path,
                    version,
                    disk.as_deref(),
                    disk_write_tx.as_ref(),
                    epoch,
                    |frame| {
                        // Publish before EXIF extraction, analysis, JPEG encoding and batched disk enqueue.
                        let mut state = state.lock();
                        if state.pending.get(&path).is_some_and(|job| job.id == id) {
                            let bytes = frame_ram_bytes(&frame);
                            state.frames.insert(
                                (path.clone(), EDGE),
                                (version, Arc::clone(&frame)),
                                bytes,
                            );
                            let _ = tx.send(CacheEvent::ThumbnailReady {
                                path: path.clone(),
                                frame,
                            });
                        }
                    },
                );
                let mut state = state.lock();
                let Some(notify) = state.finish(&path, id, None, &data) else {
                    return;
                };
                if notify {
                    let _ = tx.send(CacheEvent::MetadataReady {
                        path,
                        analysis: data,
                    });
                }
            });
        }
    }

    pub(super) fn schedule_gallery_thumb(
        &self,
        path: PathBuf,
        size: u64,
        mtime: u64,
        tier: u32,
        gallery_generation: u64,
        high_priority: bool,
    ) {
        let tier = normalize_thumb_tier(tier);
        let version = Version { size, mtime };
        let epoch = self.disk.as_ref().map_or(0, |disk| disk.epoch());
        let id = {
            let mut state = self.thumbnails.lock();
            if state.invalidate_replaced(&path, version) {
                let _ = self
                    .tx
                    .send(CacheEvent::ThumbnailInvalidated { path: path.clone() });
            }
            let Some(id) = state.request_gallery(&path, tier, version) else {
                return;
            };
            id
        };

        let state = Arc::clone(&self.thumbnails);
        let disk = self.disk.clone();
        let disk_write_tx = self.disk_write_tx.clone();
        let tx = self.tx.clone();

        let task = move || {
            if !state.lock().claim_gallery(&path, tier, id) {
                return;
            }
            // Fast path: for tier <= 256, lock-free MVCC read from L3 disk cache avoids touching huge source files!
            if tier <= EDGE
                && let Some(d) = disk.as_deref()
                && let Ok(Some((rec, needs_touch))) = d.get_entry_readonly(&path, version.size, version.mtime)
                && let Ok(decoded) =
                    decode_jpeg_bytes_bgra(&rec.thumb_jpeg, tier, None, DecodeSource::Raster)
            {
                let frame = Arc::new(decoded);
                let finished = state.lock().finish_gallery(&path, tier, id, Some(&frame));
                if finished {
                    let _ = tx.send(CacheEvent::GalleryThumbnailReady {
                        path: path.clone(),
                        tier,
                        frame,
                    });
                }
                if needs_touch && state.lock().is_gallery_current(gallery_generation) {
                    d.touch(&path, version.size, version.mtime);
                }
                return;
            }

            // Cold decode at requested tier using reduced-IDCT / embedded RAW preview
            match decode_thumbnail(&path, tier) {
                Ok(decoded) => {
                    let frame = Arc::new(decoded);
                    let finished = state.lock().finish_gallery(&path, tier, id, Some(&frame));
                    if finished {
                        let _ = tx.send(CacheEvent::GalleryThumbnailReady {
                            path: path.clone(),
                            tier,
                            frame: Arc::clone(&frame),
                        });
                        // Populate L3 disk cache for settled 256px thumbnails so re-opening large
                        // folders hits NVMe cache on subsequent visits, skipping if user scrolled away.
                        if tier == EDGE
                            && disk.is_some()
                            && state.lock().is_gallery_current(gallery_generation)
                        {
                            let _ = finalize_decoded(
                                &path,
                                version,
                                Some(&frame),
                                disk.as_deref(),
                                disk_write_tx.as_ref(),
                                epoch,
                            );
                        }
                    }
                }
                Err(_) => {
                    let finished = state.lock().finish_gallery(&path, tier, id, None);
                    if finished {
                        let _ = tx.send(CacheEvent::GalleryThumbnailFailed { path });
                    }
                }
            }
        };

        if high_priority {
            self.thumb_pool.spawn(task);
        } else {
            self.prefetch_pool.spawn(task);
        }
    }
}

enum PreviewResult {
    DiskHit {
        analysis: Analysis,
        needs_touch: bool,
    },
    Decoded(Option<Arc<DecodedFrame>>),
}

fn load_fast_preview(
    path: &Path,
    v: Version,
    disk: Option<&DiskCache>,
    publish: impl FnOnce(Arc<DecodedFrame>),
) -> PreviewResult {
    // Lock-free MVCC read: never stalls behind background L3 writes/fsyncs.
    if let Some(disk) = disk
        && let Ok(Some((rec, needs_touch))) = disk.get_entry_readonly(path, v.size, v.mtime)
        && let Ok(frame) = decode_jpeg_bytes_bgra(&rec.thumb_jpeg, EDGE, None, DecodeSource::Raster)
    {
        let frame = Arc::new(frame);
        publish(Arc::clone(&frame));
        return PreviewResult::DiskHit {
            analysis: Arc::new(PhotoAnalysis {
                metadata: rec.metadata,
                histogram: rec.histogram,
                sharpness: rec.sharpness,
            }),
            needs_touch,
        };
    }
    let frame = decode_thumbnail(path, EDGE).ok().map(Arc::new);
    if let Some(ref f) = frame {
        publish(Arc::clone(f));
    }
    PreviewResult::Decoded(frame)
}

fn finalize_decoded(
    path: &Path,
    v: Version,
    frame: Option<&DecodedFrame>,
    disk: Option<&DiskCache>,
    disk_write_tx: Option<&mpsc::SyncSender<PendingDiskWrite>>,
    epoch: u64,
) -> Analysis {
    let metadata = extract_metadata(path);
    let Some(frame) = frame else {
        return Arc::new(PhotoAnalysis {
            metadata,
            ..Default::default()
        });
    };
    let hist = compute_histogram(frame);
    let sharpness = compute_sharpness_score(frame);
    if disk.is_some() {
        let jpeg = encode_thumb_jpeg(frame);
        if !jpeg.is_empty() {
            if let Some(tx) = disk_write_tx {
                // Non-blocking enqueue to batched disk writer; drop gracefully under extreme burst
                // rather than stalling thumbnail workers.
                let _ = tx.try_send(PendingDiskWrite {
                    epoch,
                    path: path.to_path_buf(),
                    size_bytes: v.size,
                    mtime_secs: v.mtime,
                    thumb_jpeg: jpeg,
                    metadata: metadata.clone(),
                    histogram: hist.clone(),
                    sharpness,
                });
            } else if let Some(disk) = disk {
                let _ = disk.put_if_current(
                    epoch, path, v.size, v.mtime, &jpeg, &metadata, &hist, sharpness,
                );
            }
        }
    }
    Arc::new(PhotoAnalysis {
        metadata,
        histogram: hist,
        sharpness,
    })
}

#[cfg(test)]
fn load(
    path: &Path,
    v: Version,
    disk: Option<&DiskCache>,
    epoch: u64,
    publish: impl FnOnce(Arc<DecodedFrame>),
) -> (Option<Arc<DecodedFrame>>, Analysis) {
    load_with_writer(path, v, disk, None, epoch, publish)
}

fn load_with_writer(
    path: &Path,
    v: Version,
    disk: Option<&DiskCache>,
    disk_write_tx: Option<&mpsc::SyncSender<PendingDiskWrite>>,
    epoch: u64,
    publish: impl FnOnce(Arc<DecodedFrame>),
) -> (Option<Arc<DecodedFrame>>, Analysis) {
    // Lock-free MVCC read on background filmstrip too; only touch when stale >= 60s.
    if let Some(disk) = disk
        && let Ok(Some((rec, needs_touch))) = disk.get_entry_readonly(path, v.size, v.mtime)
        && let Ok(frame) = decode_jpeg_bytes_bgra(&rec.thumb_jpeg, EDGE, None, DecodeSource::Raster)
    {
        let frame = Arc::new(frame);
        publish(Arc::clone(&frame));
        if needs_touch {
            disk.touch(path, v.size, v.mtime);
        }
        return (
            Some(frame),
            Arc::new(PhotoAnalysis {
                metadata: rec.metadata,
                histogram: rec.histogram,
                sharpness: rec.sharpness,
            }),
        );
    }
    let Ok(frame) = decode_thumbnail(path, EDGE) else {
        return (
            None,
            Arc::new(PhotoAnalysis {
                metadata: extract_metadata(path),
                ..Default::default()
            }),
        );
    };
    let frame = Arc::new(frame);
    publish(Arc::clone(&frame));
    let analysis = finalize_decoded(path, v, Some(&frame), disk, disk_write_tx, epoch);
    (Some(frame), analysis)
}

fn encode_thumb_jpeg(frame: &DecodedFrame) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((frame.width as usize) * (frame.height as usize) * 3);
    for px in frame.bgra_pixels.as_chunks::<4>().0 {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    let mut buf = Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
    if enc
        .encode(
            &rgb,
            frame.width,
            frame.height,
            image::ExtendedColorType::Rgb8,
        )
        .is_ok()
    {
        buf.into_inner()
    } else {
        Vec::new()
    }
}

struct ByteBoundedLruMap<K, V> {
    map: HashMap<K, (V, usize)>,
    order: VecDeque<K>,
    used_bytes: usize,
    budget_bytes: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> ByteBoundedLruMap<K, V> {
    fn new(budget_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            used_bytes: 0,
            budget_bytes: budget_bytes.max(64 * 1024),
        }
    }

    fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    fn get(&mut self, k: &K) -> Option<V> {
        if let Some((val, _)) = self.map.get(k).cloned() {
            if let Some(pos) = self.order.iter().position(|x| x == k) {
                self.order.remove(pos);
                self.order.push_back(k.clone());
            }
            Some(val)
        } else {
            None
        }
    }

    fn insert(&mut self, k: K, v: V, bytes: usize) {
        if let Some((_, old_bytes)) = self.map.insert(k.clone(), (v, bytes)) {
            self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
            self.order.retain(|x| x != &k);
        }
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.order.push_back(k);
        while self.used_bytes > self.budget_bytes && self.map.len() > 1 {
            if let Some(oldest) = self.order.pop_front() {
                if let Some((_, evicted_bytes)) = self.map.remove(&oldest) {
                    self.used_bytes = self.used_bytes.saturating_sub(evicted_bytes);
                }
            } else {
                break;
            }
        }
    }

    fn remove(&mut self, k: &K) {
        if let Some((_, old_bytes)) = self.map.remove(k) {
            self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
            self.order.retain(|p| p != k);
        }
    }
}

struct BoundedLruMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> BoundedLruMap<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(16),
        }
    }

    fn get(&mut self, k: &K) -> Option<V> {
        if let Some(val) = self.map.get(k).cloned() {
            if let Some(pos) = self.order.iter().position(|x| x == k) {
                self.order.remove(pos);
                self.order.push_back(k.clone());
            }
            Some(val)
        } else {
            None
        }
    }

    fn insert(&mut self, k: K, v: V) {
        if self.map.insert(k.clone(), v).is_some() {
            self.order.retain(|x| x != &k);
        }
        self.order.push_back(k);
        while self.map.len() > self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn remove(&mut self, k: &K) {
        if self.map.remove(k).is_some() {
            self.order.retain(|p| p != k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_codec::{ColorSpaceInfo, analyze::HistogramData, metadata::PhotoMetadata};

    fn fake_frame(edge: u32) -> Arc<DecodedFrame> {
        let len = (edge as usize) * (edge as usize) * 4;
        Arc::new(DecodedFrame {
            width: edge,
            height: edge,
            orig_width: edge * 4,
            orig_height: edge * 3,
            bgra_pixels: Arc::new(vec![0u8; len]),
            source: DecodeSource::Raster,
            color_space: ColorSpaceInfo::Srgb,
        })
    }

    #[test]
    fn jumps_cancel_obsolete_jobs_but_keep_the_new_window() {
        let mut state = ThumbnailState::default();
        let v = Version { size: 2, mtime: 1 };
        let old = PathBuf::from("a.jpg");
        let next = PathBuf::from("b.jpg");
        let Request::Queue(a) = state.request(&old, v, true) else {
            panic!()
        };
        let Request::Queue(b) = state.request(&next, v, false) else {
            panic!()
        };
        state.advance(1);
        assert!(matches!(state.request(&next,v,true),Request::Queue(id) if id==b));
        assert!(!state.claim(&old, a));
        assert!(state.claim(&next, b));
    }

    #[test]
    fn byte_budgeted_lru_evicts_oldest_tiers_to_stay_under_budget() {
        // Budget = 512 KiB; each 256x256 BGRA frame = 256 KiB -> at most 2 frames fit!
        let mut state = ThumbnailState::with_budget_bytes(512 * 1024);
        let v = Version { size: 1, mtime: 1 };
        for i in 0..5 {
            let p = PathBuf::from(format!("img_{i}.jpg"));
            let id = state.request_gallery(&p, 256, v).unwrap();
            assert!(state.claim_gallery(&p, 256, id));
            let f = fake_frame(256);
            assert!(state.finish_gallery(&p, 256, id, Some(&f)));
        }
        assert!(state.thumb_ram_bytes() <= 512 * 1024);
        assert!(state.get_thumbnail(&PathBuf::from("img_0.jpg")).is_none());
        assert!(state.get_thumbnail(&PathBuf::from("img_4.jpg")).is_some());
    }

    #[test]
    fn multi_tier_lookup_returns_lower_tier_as_fallback_and_higher_tier_as_satisfied() {
        let mut state = ThumbnailState::default();
        let p = PathBuf::from("hero.jpg");
        let v = Version { size: 10, mtime: 20 };

        let id128 = state.request_gallery(&p, 128, v).unwrap();
        assert!(state.claim_gallery(&p, 128, id128));
        state.finish_gallery(&p, 128, id128, Some(&fake_frame(128)));

        // Asking for 512 gets the 128 frame as non-satisfied instant fallback
        let (hit, satisfied) = state.get_thumbnail_for_tier(&p, 512);
        assert_eq!(hit.as_ref().map(|(t, _)| *t), Some(128));
        assert!(!satisfied);
        assert!((state.get_aspect_ratio(&p).unwrap() - (4.0 / 3.0)).abs() < 0.01);

        // Upgrading to 512 satisfies both 256 and 512 queries without extra decode
        let id512 = state.request_gallery(&p, 512, v).unwrap();
        assert!(state.claim_gallery(&p, 512, id512));
        state.finish_gallery(&p, 512, id512, Some(&fake_frame(512)));
        let (hit256, sat256) = state.get_thumbnail_for_tier(&p, 256);
        assert_eq!(hit256.as_ref().map(|(t, _)| *t), Some(512));
        assert!(sat256);
        assert!(state.request_gallery(&p, 256, v).is_none());
    }

    #[test]
    fn gallery_scroll_generation_cancels_stale_jobs_before_disk_io() {
        let mut state = ThumbnailState::default();
        let v = Version { size: 1, mtime: 1 };
        let old = PathBuf::from("row1.jpg");
        let cur = PathBuf::from("row90.jpg");
        let old_id = state.request_gallery(&old, 256, v).unwrap();
        state.advance_gallery(2);
        let cur_id = state.request_gallery(&cur, 256, v).unwrap();
        assert!(!state.claim_gallery(&old, 256, old_id));
        assert!(state.claim_gallery(&cur, 256, cur_id));
    }

    #[test]
    fn cold_preview_precedes_disk_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = DiskCache::open(&tmp.path().join("cache.redb"), 1 << 24).unwrap();
        let path = tmp.path().join("test.jpg");
        image::RgbImage::new(1024, 512).save(&path).unwrap();
        let mut published = false;
        load(
            &path,
            Version { size: 1, mtime: 1 },
            Some(&disk),
            disk.epoch(),
            |frame| {
                assert_eq!((frame.width, frame.height), (256, 128));
                assert_eq!(disk.entry_count(), 0);
                published = true;
            },
        );
        assert!(published);
        assert_eq!(disk.entry_count(), 1);
    }

    #[test]
    fn foreground_joins_prefetch_and_replaced_file_rejects_old_result() {
        let mut state = ThumbnailState::default();
        let path = PathBuf::from("a.jpg");
        let v = Version { size: 1, mtime: 1 };
        let data = Analysis::default();
        let Request::Queue(a) = state.request(&path, v, false) else {
            panic!()
        };
        assert!(matches!(state.request(&path,v,true),Request::Queue(id) if id==a));
        assert!(state.claim(&path, a));
        assert!(!state.claim(&path, a));
        assert!(matches!(state.request(&path, v, true), Request::Skip));
        assert_eq!(state.finish(&path, a, None, &data), Some(true));
        let Request::Queue(b) = state.request(&path, v, false) else {
            panic!()
        };
        let Request::Queue(c) = state.request(&path, Version { mtime: 2, ..v }, true) else {
            panic!()
        };
        assert_eq!(state.finish(&path, b, None, &data), None);
        assert_eq!(state.finish(&path, c, None, &data), Some(true));
    }

    #[test]
    fn unreadable_disk_jpeg_is_regenerated_from_source() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("test.png");
        image::RgbImage::new(16, 32).save(&path).unwrap();
        let disk = DiskCache::open(&tmp.path().join("test.redb"), 1 << 24).unwrap();
        disk.put_entry(
            &path,
            1,
            2,
            b"broken",
            &PhotoMetadata::default(),
            &HistogramData::default(),
            0.0,
        )
        .unwrap();
        let version = Version { size: 1, mtime: 2 };
        let (frame, _) = load(&path, version, Some(&disk), disk.epoch(), |_| {});
        assert_eq!(frame.unwrap().height, 32);
        // Removing this disposable input forces the second read to use the repaired record.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            load(&path, version, Some(&disk), disk.epoch(), |_| {})
                .0
                .unwrap()
                .height,
            32
        );
    }

    #[test]
    fn pre_clear_job_only_warms_ram_and_replacement_drops_stale_pixels() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = DiskCache::open(&tmp.path().join("test.redb"), 1 << 24).unwrap();
        let old_epoch = disk.epoch();
        disk.clear().unwrap();
        let path = tmp.path().join("test.png");
        image::RgbImage::new(16, 32).save(&path).unwrap();
        let v = Version { size: 1, mtime: 2 };
        let (frame, data) = load(&path, v, Some(&disk), old_epoch, |_| {});
        assert_eq!(disk.entry_count(), 0);
        let mut state = ThumbnailState::default();
        let Request::Queue(id) = state.request(&path, v, true) else {
            panic!()
        };
        state.finish(&path, id, frame.as_ref(), &data);
        assert!(state.get_thumbnail(&path).is_some());
        assert!(state.invalidate_replaced(&path, Version { size: 2, ..v }));
        assert!(state.get_thumbnail(&path).is_none());
        assert!(state.get_metadata(&path).is_none());
    }
}
