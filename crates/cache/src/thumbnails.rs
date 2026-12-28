//! Path-versioned thumbnail, EXIF and analysis pipeline. Decoding and disk
//! access happen outside the RAM state lock.
use crate::{CacheEngine, CacheEvent, PhotoAnalysis, disk::DiskCache};
use lumaview_codec::analyze::{compute_histogram, compute_sharpness_score};
use lumaview_codec::metadata::extract_metadata;
use lumaview_codec::raster::{decode_jpeg_bytes_bgra, decode_thumbnail};
use lumaview_codec::{DecodeSource, DecodedFrame};
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const EDGE: u32 = 256;
const MAX_THUMBS_RAM: usize = 512;
const MAX_METADATA_RAM: usize = 2048;
type Analysis = Arc<PhotoAnalysis>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    size: u64,
    mtime: u64,
}

struct Pending {
    version: Version,
    notify: bool,
    id: u64,
}

pub(super) struct ThumbnailState {
    frames: BoundedLruMap<PathBuf, (Version, Arc<DecodedFrame>)>,
    metadata: BoundedLruMap<PathBuf, (Version, Analysis)>,
    pending: HashMap<PathBuf, Pending>,
    next_id: u64,
}

impl Default for ThumbnailState {
    fn default() -> Self {
        Self {
            frames: BoundedLruMap::new(MAX_THUMBS_RAM),
            metadata: BoundedLruMap::new(MAX_METADATA_RAM),
            pending: HashMap::new(),
            next_id: 0,
        }
    }
}

enum Request {
    Queue(u64),
    Cached(Analysis),
    Skip,
}

impl ThumbnailState {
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
                // Navigating to a prefetched thumbnail must also deliver its metadata.
                job.notify |= notify;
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
                version,
                notify,
                id: self.next_id,
            },
        );
        Request::Queue(self.next_id)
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
                let _ = self.tx.send(CacheEvent::MetadataReady { path, analysis });
                return;
            }
            Request::Queue(id) => id,
        };
        let state = Arc::clone(&self.thumbnails);
        let disk = self.disk.clone();
        let tx = self.tx.clone();
        self.thumb_pool.spawn(move || {
            let (frame, data) = load(&path, version, disk.as_deref(), epoch);
            let frame = frame.map(Arc::new);
            let mut state = state.lock();
            let Some(notify) = state.finish(&path, id, frame.as_ref(), &data) else {
                return;
            };
            if let Some(frame) = frame {
                let _ = tx.send(CacheEvent::ThumbnailReady {
                    path: path.clone(),
                    frame,
                });
            }
            if notify {
                let _ = tx.send(CacheEvent::MetadataReady {
                    path,
                    analysis: data,
                });
            }
        });
    }
}

fn load(
    path: &Path,
    v: Version,
    disk: Option<&DiskCache>,
    epoch: u64,
) -> (Option<DecodedFrame>, Analysis) {
    // A corrupt JPEG is a cache miss, not a successful metadata-only result.
    if let Some(disk) = disk
        && let Ok(Some(rec)) = disk.get_entry(path, v.size, v.mtime)
        && let Ok(frame) = decode_jpeg_bytes_bgra(&rec.thumb_jpeg, EDGE, None, DecodeSource::Raster)
    {
        return (
            Some(frame),
            Arc::new(PhotoAnalysis {
                metadata: rec.metadata,
                histogram: rec.histogram,
                sharpness: rec.sharpness,
            }),
        );
    }
    let metadata = extract_metadata(path);
    let Ok(frame) = decode_thumbnail(path, EDGE) else {
        return (
            None,
            Arc::new(PhotoAnalysis {
                metadata,
                ..Default::default()
            }),
        );
    };
    let hist = compute_histogram(&frame);
    let sharpness = compute_sharpness_score(&frame);
    if let Some(disk) = disk {
        let jpeg = encode_thumb_jpeg(&frame);
        if !jpeg.is_empty() {
            let _ = disk.put_if_current(
                epoch, path, v.size, v.mtime, &jpeg, &metadata, &hist, sharpness,
            );
        }
    }
    (
        Some(frame),
        Arc::new(PhotoAnalysis {
            metadata,
            histogram: hist,
            sharpness,
        }),
    )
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
    fn foreground_joins_prefetch_and_replaced_file_rejects_old_result() {
        let mut state = ThumbnailState::default();
        let path = PathBuf::from("a.jpg");
        let v = Version { size: 1, mtime: 1 };
        let data = Analysis::default();
        let Request::Queue(a) = state.request(&path, v, false) else {
            panic!()
        };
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
        let (frame, _) = load(&path, version, Some(&disk), disk.epoch());
        assert_eq!(frame.unwrap().height, 32);
        // Removing this disposable input forces the second read to use the repaired record.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            load(&path, version, Some(&disk), disk.epoch())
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
        let (frame, data) = load(&path, v, Some(&disk), old_epoch);
        assert_eq!(disk.entry_count(), 0);
        let mut state = ThumbnailState::default();
        let Request::Queue(id) = state.request(&path, v, true) else {
            panic!()
        };
        state.finish(&path, id, frame.map(Arc::new).as_ref(), &data);
        assert!(state.get_thumbnail(&path).is_some());
        assert!(state.invalidate_replaced(&path, Version { size: 2, ..v }));
        assert!(state.get_thumbnail(&path).is_none());
        assert!(state.get_metadata(&path).is_none());
    }
}
