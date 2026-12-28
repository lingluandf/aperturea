//! LumaView four-tier anti-mosaic cache engine orchestrator.

pub mod disk;
pub mod memory;
pub mod scheduler;
pub mod vram;

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

const MAX_THUMBS_RAM: usize = 512;
const MAX_METADATA_RAM: usize = 2048;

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

    fn contains_key(&self, k: &K) -> bool {
        self.map.contains_key(k)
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

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

use lumaview_codec::analyze::{HistogramData, compute_histogram, compute_sharpness_score};
use lumaview_codec::metadata::{PhotoMetadata, extract_metadata};
use lumaview_codec::raster::{decode_display_frame, decode_thumbnail};
use lumaview_codec::{DecodeMode, DecodedFrame};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use parking_lot::Mutex;

use crate::disk::DiskCache;
use crate::memory::{MemoryCache, MemoryCacheStats};
use crate::scheduler::{compute_directional_prefetch_indices, compute_radial_thumbnail_indices};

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

#[derive(Clone, Debug)]
pub enum CacheEvent {
    DisplayReady {
        index: usize,
        generation: u64,
        path: PathBuf,
        true_raw: bool,
        frame: Arc<DecodedFrame>,
    },
    ThumbnailReady {
        path: PathBuf,
        frame: Arc<DecodedFrame>,
    },
    MetadataReady {
        path: PathBuf,
        metadata: PhotoMetadata,
        histogram: HistogramData,
        sharpness: f32,
    },
    DecodeFailed {
        index: usize,
        generation: u64,
        path: PathBuf,
        error: String,
        missing_hevc_codec: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct InFlightState {
    wanted_gen: u64,
    active_waiter: Option<(usize, u64)>,
}

pub struct CacheEngine {
    memory: Arc<Mutex<MemoryCache>>,
    thumbs: Arc<Mutex<BoundedLruMap<PathBuf, Arc<DecodedFrame>>>>,
    metadata_map: Arc<Mutex<BoundedLruMap<PathBuf, (PhotoMetadata, HistogramData, f32)>>>,
    in_flight_display: Arc<Mutex<HashMap<CacheKey, InFlightState>>>,
    in_flight_thumbs: Arc<Mutex<HashSet<PathBuf>>>,
    disk: Option<Arc<DiskCache>>,
    monitor_icc: Arc<Mutex<Option<Vec<u8>>>>,
    current_gen: Arc<AtomicU64>,
    tx: mpsc::Sender<CacheEvent>,
    rx: Mutex<mpsc::Receiver<CacheEvent>>,
    active_pool: rayon::ThreadPool,
    prefetch_pool: rayon::ThreadPool,
    thumb_pool: rayon::ThreadPool,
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
        let thumb_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(thumb_threads)
            .thread_name(|i| format!("lumaview-thumb-{i}"))
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            memory: Arc::new(Mutex::new(MemoryCache::new(ram_budget_bytes))),
            thumbs: Arc::new(Mutex::new(BoundedLruMap::new(MAX_THUMBS_RAM))),
            metadata_map: Arc::new(Mutex::new(BoundedLruMap::new(MAX_METADATA_RAM))),
            in_flight_display: Arc::new(Mutex::new(HashMap::new())),
            in_flight_thumbs: Arc::new(Mutex::new(HashSet::new())),
            disk,
            monitor_icc: Arc::new(Mutex::new(None)),
            current_gen: Arc::new(AtomicU64::new(0)),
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
        *self.monitor_icc.lock() = icc;
    }

    pub fn set_ram_budget_bytes(&self, bytes: usize) {
        self.memory.lock().set_budget_bytes(bytes);
    }

    pub fn set_prefetch_window(&mut self, ahead: usize, behind: usize) {
        self.prefetch_ahead = ahead.clamp(2, 24);
        self.prefetch_behind = behind.clamp(1, 8);
    }

    pub fn memory_stats(&self) -> MemoryCacheStats {
        self.memory.lock().stats()
    }

    pub fn disk_entry_count(&self) -> u64 {
        self.disk.as_ref().map(|d| d.entry_count()).unwrap_or(0)
    }

    pub fn clear_disk_cache(&self) -> Result<(), String> {
        if let Some(disk) = &self.disk {
            disk.clear()?;
        }
        self.thumbs.lock().clear();
        self.metadata_map.lock().clear();
        Ok(())
    }

    pub fn get_cached_display(&self, key: &CacheKey) -> Option<Arc<DecodedFrame>> {
        self.memory.lock().get(key)
    }

    pub fn get_thumbnail(&self, path: &PathBuf) -> Option<Arc<DecodedFrame>> {
        self.thumbs.lock().get(path)
    }

    pub fn get_metadata(&self, path: &PathBuf) -> Option<(PhotoMetadata, HistogramData, f32)> {
        self.metadata_map.lock().get(path)
    }

    pub fn poll_ready_events(&self) -> Vec<CacheEvent> {
        let rx = self.rx.lock();
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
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
        self.current_gen.store(generation, Ordering::SeqCst);

        let active = &entries[index];
        let active_layer = if true_raw && active.has_raw() {
            ActiveLayer::RawTrueSensor
        } else {
            active.default_layer()
        };
        let active_path = active.path_for_layer(active_layer).to_path_buf();
        let active_key = CacheKey::new(
            active_path.clone(),
            active.mtime_secs,
            active.size_bytes,
            ResolutionTier::DisplayProxy(max_edge),
            true_raw,
        );
        self.memory.lock().set_pinned(Some(active_key.clone()));

        // 1. High-priority current frame
        if let Some(frame) = self.memory.lock().get(&active_key) {
            let _ = self.tx.send(CacheEvent::DisplayReady {
                index,
                generation,
                path: active_path.clone(),
                true_raw,
                frame,
            });
        } else {
            self.schedule_display_decode(index, generation, active_key, max_edge, true);
        }

        // 2. Active metadata + histogram
        self.schedule_metadata_and_thumb(active_path, active.size_bytes, active.mtime_secs, true);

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
            let p = entry.primary_path().to_path_buf();
            let k = CacheKey::new(
                p,
                entry.mtime_secs,
                entry.size_bytes,
                ResolutionTier::DisplayProxy(max_edge),
                false,
            );
            if !self.memory.lock().contains(&k) {
                self.schedule_display_decode(n_idx, generation, k, max_edge, false);
            }
        }

        // 4. Low-priority radial thumbnails for filmstrip
        let radial = compute_radial_thumbnail_indices(index, entries.len(), 64);
        for r_idx in radial {
            let entry = &entries[r_idx];
            let p = entry.primary_path().to_path_buf();
            if !self.thumbs.lock().contains_key(&p) {
                self.schedule_metadata_and_thumb(p, entry.size_bytes, entry.mtime_secs, false);
            }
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
        // Advance current_gen monotonically so active layer toggles never self-cancel as stale
        self.current_gen.fetch_max(generation, Ordering::SeqCst);
        let tier = if max_edge == 0 {
            ResolutionTier::FullRes
        } else {
            ResolutionTier::DisplayProxy(max_edge)
        };
        let key = CacheKey::new(path.clone(), mtime_secs, size_bytes, tier, true_raw);
        if let Some(frame) = self.memory.lock().get(&key) {
            let _ = self.tx.send(CacheEvent::DisplayReady {
                index,
                generation,
                path,
                true_raw,
                frame,
            });
            return;
        }
        self.schedule_display_decode(index, generation, key, max_edge, true);
    }

    fn schedule_display_decode(
        &self,
        index: usize,
        generation: u64,
        key: CacheKey,
        max_edge: u32,
        emit_event: bool,
    ) {
        {
            let mut flight = self.in_flight_display.lock();
            if let Some(state) = flight.get_mut(&key) {
                // Promote existing in-flight prefetch to the newest generation & active waiter
                // instead of dropping the request and letting the stale prefetch self-cancel!
                state.wanted_gen = state.wanted_gen.max(generation);
                if emit_event {
                    state.active_waiter = Some((index, generation));
                }
                return;
            }
            flight.insert(
                key.clone(),
                InFlightState {
                    wanted_gen: generation,
                    active_waiter: if emit_event {
                        Some((index, generation))
                    } else {
                        None
                    },
                },
            );
        }
        let memory = Arc::clone(&self.memory);
        let in_flight = Arc::clone(&self.in_flight_display);
        let current_gen = Arc::clone(&self.current_gen);
        let monitor_icc = self.monitor_icc.lock().clone();
        let tx = self.tx.clone();

        // Dedicated high-priority pool for active display/layer requests so prefetch jobs never stall UI
        let target_pool = if emit_event {
            &self.active_pool
        } else {
            &self.prefetch_pool
        };

        target_pool.spawn(move || {
            // Generation guard: abort only if this key has NOT been promoted to the current generation
            let latest = current_gen.load(Ordering::SeqCst);
            let still_wanted = in_flight
                .lock()
                .get(&key)
                .is_some_and(|s| s.wanted_gen >= latest);
            if !still_wanted {
                in_flight.lock().remove(&key);
                return;
            }

            let mode = if key.true_raw {
                DecodeMode::TrueRaw
            } else {
                DecodeMode::FastPreview
            };
            let result = decode_display_frame(&key.path, max_edge, monitor_icc.as_deref(), mode);
            let final_state = in_flight.lock().remove(&key);

            match result {
                Ok(frame) => {
                    let arc_frame = Arc::new(frame);
                    memory.lock().insert(key.clone(), Arc::clone(&arc_frame));
                    if let Some(st) = final_state
                        && let Some((wait_idx, wait_gen)) = st.active_waiter
                        && current_gen.load(Ordering::SeqCst) == wait_gen
                    {
                        let _ = tx.send(CacheEvent::DisplayReady {
                            index: wait_idx,
                            generation: wait_gen,
                            path: key.path,
                            true_raw: key.true_raw,
                            frame: arc_frame,
                        });
                    }
                }
                Err(err) => {
                    if let Some(st) = final_state
                        && let Some((wait_idx, wait_gen)) = st.active_waiter
                        && current_gen.load(Ordering::SeqCst) == wait_gen
                    {
                        let missing_hevc =
                            matches!(err, lumaview_codec::CodecError::MissingSystemHevcCodec);
                        let _ = tx.send(CacheEvent::DecodeFailed {
                            index: wait_idx,
                            generation: wait_gen,
                            path: key.path,
                            error: err.to_string(),
                            missing_hevc_codec: missing_hevc,
                        });
                    }
                }
            }
        });
    }

    fn schedule_metadata_and_thumb(
        &self,
        path: PathBuf,
        size_bytes: u64,
        mtime_secs: u64,
        emit_metadata: bool,
    ) {
        if self.thumbs.lock().contains_key(&path)
            && (!emit_metadata || self.metadata_map.lock().contains_key(&path))
        {
            return;
        }
        {
            let mut flight = self.in_flight_thumbs.lock();
            if !flight.insert(path.clone()) {
                return;
            }
        }
        let thumbs = Arc::clone(&self.thumbs);
        let meta_map = Arc::clone(&self.metadata_map);
        let in_flight = Arc::clone(&self.in_flight_thumbs);
        let disk = self.disk.clone();
        let tx = self.tx.clone();

        self.thumb_pool.spawn(move || {
            // Check L3 persistent disk cache first
            if let Some(d) = &disk {
                if let Ok(Some(rec)) = d.get_entry(&path, size_bytes, mtime_secs) {
                    if let Ok(thumb_frame) = lumaview_codec::raster::decode_jpeg_bytes_bgra(
                        &rec.thumb_jpeg,
                        256,
                        None,
                        lumaview_codec::DecodeSource::Raster,
                    ) {
                        let arc_t = Arc::new(thumb_frame);
                        thumbs.lock().insert(path.clone(), Arc::clone(&arc_t));
                        let _ = tx.send(CacheEvent::ThumbnailReady {
                            path: path.clone(),
                            frame: arc_t,
                        });
                    }
                    meta_map.lock().insert(
                        path.clone(),
                        (rec.metadata.clone(), rec.histogram.clone(), rec.sharpness),
                    );
                    if emit_metadata {
                        let _ = tx.send(CacheEvent::MetadataReady {
                            path: path.clone(),
                            metadata: rec.metadata,
                            histogram: rec.histogram,
                            sharpness: rec.sharpness,
                        });
                    }
                    in_flight.lock().remove(&path);
                    return;
                }
            }

            // Cache miss: decode 256px crisp thumbnail + EXIF/histogram/sharpness and persist to L3
            let metadata = extract_metadata(&path);
            let mut hist = HistogramData::default();
            let mut sharpness = 0.0f32;
            let mut encoded_thumb = Vec::new();

            if let Ok(thumb_frame) = decode_thumbnail(&path, 256) {
                hist = compute_histogram(&thumb_frame);
                sharpness = compute_sharpness_score(&thumb_frame);
                encoded_thumb = encode_thumb_jpeg(&thumb_frame);

                let arc_t = Arc::new(thumb_frame);
                thumbs.lock().insert(path.clone(), Arc::clone(&arc_t));
                let _ = tx.send(CacheEvent::ThumbnailReady {
                    path: path.clone(),
                    frame: arc_t,
                });
            }

            meta_map
                .lock()
                .insert(path.clone(), (metadata.clone(), hist.clone(), sharpness));

            if let Some(d) = &disk && !encoded_thumb.is_empty() {
                let _ = d.put_entry(
                    &path,
                    size_bytes,
                    mtime_secs,
                    &encoded_thumb,
                    &metadata,
                    &hist,
                    sharpness,
                );
            }

            if emit_metadata {
                let _ = tx.send(CacheEvent::MetadataReady {
                    path: path.clone(),
                    metadata,
                    histogram: hist,
                    sharpness,
                });
            }

            in_flight.lock().remove(&path);
        });
    }
}

fn encode_thumb_jpeg(frame: &DecodedFrame) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((frame.width as usize) * (frame.height as usize) * 3);
    for px in frame.bgra_pixels.chunks_exact(4) {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    let mut buf = Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
    if enc
        .encode(&rgb, frame.width, frame.height, image::ExtendedColorType::Rgb8)
        .is_ok()
    {
        buf.into_inner()
    } else {
        Vec::new()
    }
}
