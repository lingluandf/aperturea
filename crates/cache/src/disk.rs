//! L3 Persistent local NVMe disk cache backed by `redb` with `blake3` fingerprinting
//! and true timestamp/sequence-ordered LRU eviction.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use lumaview_codec::analyze::HistogramData;
use lumaview_codec::metadata::PhotoMetadata;
use parking_lot::Mutex;
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};

const CACHE_TABLE: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("lumaview_entries_v1");
const LRU_ORDER_TABLE: TableDefinition<u64, &[u8; 32]> =
    TableDefinition::new("lumaview_lru_seq_v1");
const KEY_SEQ_TABLE: TableDefinition<&[u8; 32], u64> = TableDefinition::new("lumaview_key_seq_v1");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiskCachedRecord {
    pub thumb_jpeg: Vec<u8>,
    pub metadata: PhotoMetadata,
    pub histogram: HistogramData,
    pub sharpness: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DiskMetaPayload<M = PhotoMetadata, H = HistogramData> {
    metadata: M,
    histogram: H,
    sharpness: f32,
}

const BIN_MAGIC: &[u8; 4] = b"LV02";

fn encode_disk_record(
    thumb_jpeg: &[u8],
    metadata: &PhotoMetadata,
    histogram: &HistogramData,
    sharpness: f32,
) -> Result<Vec<u8>, String> {
    let meta_json = serde_json::to_vec(&DiskMetaPayload {
        metadata,
        histogram,
        sharpness,
    })
    .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(8 + thumb_jpeg.len() + meta_json.len());
    out.extend_from_slice(BIN_MAGIC);
    out.extend_from_slice(&(thumb_jpeg.len() as u32).to_le_bytes());
    out.extend_from_slice(thumb_jpeg);
    out.extend_from_slice(&meta_json);
    Ok(out)
}

fn decode_disk_record(bytes: &[u8]) -> Result<DiskCachedRecord, String> {
    if bytes.len() >= 8 && &bytes[0..4] == BIN_MAGIC {
        let thumb_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let thumb_end = 8usize.saturating_add(thumb_len);
        if thumb_end <= bytes.len() {
            let thumb_jpeg = bytes[8..thumb_end].to_vec();
            let meta: DiskMetaPayload =
                serde_json::from_slice(&bytes[thumb_end..]).map_err(|e| e.to_string())?;
            return Ok(DiskCachedRecord {
                thumb_jpeg,
                metadata: meta.metadata,
                histogram: meta.histogram,
                sharpness: meta.sharpness,
            });
        }
    }
    serde_json::from_slice::<DiskCachedRecord>(bytes).map_err(|e| e.to_string())
}

pub struct DiskCache {
    db: Mutex<Database>,
    next_seq: AtomicU64,
    epoch: AtomicU64,
    max_bytes: u64,
}

impl DiskCache {
    pub fn open(db_path: &Path, max_bytes: u64) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let db = Database::create(db_path).map_err(|e| e.to_string())?;
        let mut init_seq = 1u64;
        {
            let write_txn = db.begin_write().map_err(|e| e.to_string())?;
            {
                let _ = write_txn
                    .open_table(CACHE_TABLE)
                    .map_err(|e| e.to_string())?;
                let lru = write_txn
                    .open_table(LRU_ORDER_TABLE)
                    .map_err(|e| e.to_string())?;
                let _ = write_txn
                    .open_table(KEY_SEQ_TABLE)
                    .map_err(|e| e.to_string())?;
                if let Ok(Some((last_k, _))) = lru.last() {
                    init_seq = last_k.value().saturating_add(1);
                }
            }
            write_txn.commit().map_err(|e| e.to_string())?;
        }
        Ok(Self {
            db: Mutex::new(db),
            next_seq: AtomicU64::new(init_seq),
            epoch: AtomicU64::new(0),
            max_bytes: max_bytes.max(16 * 1024 * 1024),
        })
    }

    pub fn fingerprint(path: &Path, size_bytes: u64, mtime_secs: u64) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        // Invalidate older thumbnails that may carry the pre-normalization orientation.
        hasher.update(b"upright-v2");
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update(&size_bytes.to_le_bytes());
        hasher.update(&mtime_secs.to_le_bytes());
        *hasher.finalize().as_bytes()
    }

    pub fn get_entry(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
    ) -> Result<Option<DiskCachedRecord>, String> {
        let key = Self::fingerprint(path, size_bytes, mtime_secs);
        let db = self.db.lock();
        let rec = {
            let read_txn = db.begin_read().map_err(|e| e.to_string())?;
            let table = read_txn
                .open_table(CACHE_TABLE)
                .map_err(|e| e.to_string())?;
            let Some(guard) = table.get(&key).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            decode_disk_record(guard.value())?
        };

        // Touch recency in LRU index so hot entries survive eviction
        let new_seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        if let Ok(write_txn) = db.begin_write() {
            let ok = (|| -> Result<(), Box<dyn std::error::Error>> {
                let mut lru = write_txn.open_table(LRU_ORDER_TABLE)?;
                let mut key_seq = write_txn.open_table(KEY_SEQ_TABLE)?;
                let old_seq = key_seq.get(&key)?.map(|g| g.value());
                if let Some(os) = old_seq {
                    let _ = lru.remove(os);
                }
                let _ = lru.insert(new_seq, &key);
                let _ = key_seq.insert(&key, new_seq);
                Ok(())
            })();
            if ok.is_ok() {
                let _ = write_txn.commit();
            }
        }
        Ok(Some(rec))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_entry(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
        thumb_jpeg: &[u8],
        metadata: &PhotoMetadata,
        histogram: &HistogramData,
        sharpness: f32,
    ) -> Result<(), String> {
        self.put_if_current(
            self.epoch(),
            path,
            size_bytes,
            mtime_secs,
            thumb_jpeg,
            metadata,
            histogram,
            sharpness,
        )
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn put_if_current(
        &self,
        epoch: u64,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
        thumb_jpeg: &[u8],
        metadata: &PhotoMetadata,
        histogram: &HistogramData,
        sharpness: f32,
    ) -> Result<(), String> {
        let key = Self::fingerprint(path, size_bytes, mtime_secs);
        let payload = encode_disk_record(thumb_jpeg, metadata, histogram, sharpness)?;
        let db = self.db.lock();
        // The same mutex serializes clearing and committing. A queued decode
        // may still satisfy the visible filmstrip but cannot undo a disk clear.
        if self.epoch() != epoch {
            return Ok(());
        }
        let new_seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let write_txn = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = write_txn
                .open_table(CACHE_TABLE)
                .map_err(|e| e.to_string())?;
            let mut lru = write_txn
                .open_table(LRU_ORDER_TABLE)
                .map_err(|e| e.to_string())?;
            let mut key_seq = write_txn
                .open_table(KEY_SEQ_TABLE)
                .map_err(|e| e.to_string())?;

            let old_seq = key_seq
                .get(&key)
                .map_err(|e| e.to_string())?
                .map(|g| g.value());
            if let Some(os) = old_seq {
                let _ = lru.remove(os);
            }
            let _ = table.insert(&key, payload.as_slice());
            let _ = lru.insert(new_seq, &key);
            let _ = key_seq.insert(&key, new_seq);

            // True LRU eviction: prune lowest-sequence (oldest untouched) entries while over budget
            loop {
                let stats = table.stats().map_err(|e| e.to_string())?;
                if stats.stored_bytes() <= self.max_bytes || table.len().unwrap_or(0) <= 1 {
                    break;
                }
                let mut victims: Vec<(u64, [u8; 32])> = Vec::with_capacity(16);
                if let Ok(iter) = lru.iter() {
                    for item in iter.take(16).flatten() {
                        let seq = item.0.value();
                        let k = *item.1.value();
                        if k != key {
                            victims.push((seq, k));
                        }
                    }
                }
                if victims.is_empty() {
                    break;
                }
                for (seq, old_k) in victims {
                    let _ = lru.remove(seq);
                    let _ = key_seq.remove(&old_k);
                    let _ = table.remove(&old_k);
                }
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn entry_count(&self) -> u64 {
        let db = self.db.lock();
        let Ok(read_txn) = db.begin_read() else {
            return 0;
        };
        let Ok(table) = read_txn.open_table(CACHE_TABLE) else {
            return 0;
        };
        table.len().unwrap_or(0)
    }

    pub fn clear(&self) -> Result<(), String> {
        let mut db = self.db.lock();
        let write_txn = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = write_txn
                .open_table(CACHE_TABLE)
                .map_err(|e| e.to_string())?;
            let mut lru = write_txn
                .open_table(LRU_ORDER_TABLE)
                .map_err(|e| e.to_string())?;
            let mut key_seq = write_txn
                .open_table(KEY_SEQ_TABLE)
                .map_err(|e| e.to_string())?;

            let keys: Vec<[u8; 32]> = table
                .iter()
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|(k, _)| *k.value())
                .collect();
            for k in keys {
                let _ = table.remove(&k);
                let _ = key_seq.remove(&k);
            }
            let seqs: Vec<u64> = lru
                .iter()
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|(s, _)| s.value())
                .collect();
            for s in seqs {
                let _ = lru.remove(s);
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        self.epoch.fetch_add(1, Ordering::Release);
        let _ = db.compact();
        Ok(())
    }
}
