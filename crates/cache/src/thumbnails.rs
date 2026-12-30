//! Path-versioned thumbnail, EXIF and analysis pipeline. Decoding and disk
//! access happen outside the RAM state lock.
use crate::{CacheEngine, CacheEvent, PhotoAnalysis, disk::{DiskCache, PendingDiskWrite}};
use lumaview_codec::analyze::{compute_histogram, compute_sharpness_score};
use lumaview_codec::metadata::extract_metadata;
use lumaview_codec::raster::{decode_jpeg_bytes_bgra, decode_thumbnail};
use lumaview_codec::{DecodeSource, DecodedFrame};
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

const EDGE: u32 = 256;
// Keep thumbnail RAM bounded during long high-speed browsing sessions. The active
// direction is prewarmed first, and this LRU cap prevents the filmstrip from growing
// with album size.
const MAX_THUMBS_RAM: usize = 256;
const MAX_METADATA_RAM: usize = 2048;
type Analysis = Arc<PhotoAnalysis>;

#[derive(Clone, Copy, PartialEq, Eq)]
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

pub(super) struct ThumbnailState {
    frames: BoundedLruMap<PathBuf, (Version, Arc<DecodedFrame>)>,
    metadata: BoundedLruMap<PathBuf, (Version, Analysis)>,
    pending: HashMap<PathBuf, Pending>,
    next_id: u64,
    generation: u64,
}

impl Default for ThumbnailState {
    fn default() -> Self {
        Self {
            frames: BoundedLruMap::new(MAX_THUMBS_RAM),
            metadata: BoundedLruMap::new(MAX_METADATA_RAM),
            pending: HashMap::new(),
            next_id: 0,
            generation: 0,
        }
    }
}

enum Request {
    Queue(u64),
    Cached(Analysis),
    Skip,
}

impl ThumbnailState {
    pub(super) fn advance(&mut self, generation: u64) {
        self.generation = self.generation.max(generation);
    }

    fn invalidate_replaced(&mut self, path: &PathBuf, version: Version) -> bool {
        let changed = self
            .frames
            .map
            .get(path)
            .is_some_and(|(old, _)| *old != version)
            || self
                .metadata
                .map
                .get(path)
                .is_some_and(|(old, _)| *old != version);
        if changed {
            self.frames.remove(path);
            self.metadata.remove(path);
        }
        changed
    }
    pub fn get_thumbnail(&mut self, path: &PathBuf) -> Option<Arc<DecodedFrame>> {
        self.frames.get(path).map(|(_, frame)| frame)
    }
    pub fn get_metadata(&mut self, path: &PathBuf) -> Option<Analysis> {
        self.metadata.get(path).map(|(_, data)| data)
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
        if self
            .frames
            .map
            .get(path)
            .is_some_and(|(v, _)| *v == version)
        {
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
            self.frames
                .insert(path.clone(), (job.version, Arc::clone(frame)));
        }
        self.metadata
            .insert(path.clone(), (job.version, data.clone()));
        Some(job.notify)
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
                        guard
                            .frames
                            .insert(path.clone(), (version, Arc::clone(&frame)));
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
                            state
                                .frames
                                .insert(path.clone(), (version, Arc::clone(&frame)));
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
    use lumaview_codec::{analyze::HistogramData, metadata::PhotoMetadata};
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
