//! L3 Persistent local NVMe disk cache backed by `redb` with `blake3` fingerprinting
//! and true timestamp/sequence-ordered LRU eviction.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use lumaview_codec::analyze::HistogramData;
use lumaview_codec::metadata::PhotoMetadata;
use lumaview_adjust::AdjustmentParams;
use parking_lot::{Mutex, RwLock};
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};

const CACHE_TABLE: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("lumaview_entries_v1");
const LRU_ORDER_TABLE: TableDefinition<u64, &[u8; 32]> =
    TableDefinition::new("lumaview_lru_seq_v1");
const KEY_SEQ_TABLE: TableDefinition<&[u8; 32], u64> = TableDefinition::new("lumaview_key_seq_v1");

const ACCESSED: TableDefinition<u64, u64> = TableDefinition::new("lumaview_access_secs_v1");
/// Persistent, non-expiring adjustment sidecar records. This table is deliberately
/// outside the LRU/TTL tables so a user's edits survive cache cleanup and restarts.
const ADJUSTMENT_PARAMS: TableDefinition<&[u8; 32], &[u8]> =
    TableDefinition::new("lumaview_adjustment_params_v1");
const TTL: u64 = 3600;
const TOUCH_INTERVAL_SECS: u64 = 60;

fn expired(now: u64, last: Option<u64>) -> bool {
    last.is_none_or(|last| now.saturating_sub(last) >= TTL)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiskCachedRecord {
    pub thumb_jpeg: Vec<u8>,
    pub metadata: PhotoMetadata,
    pub histogram: HistogramData,
    pub sharpness: f32,
}

pub(super) struct PendingDiskWrite {
    pub epoch: u64,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub mtime_secs: u64,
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
    // RwLock allows concurrent MVCC `begin_read()` calls (and non-blocking reads alongside writes).
    // Only `clear()`/`compact()` needs an exclusive write lock on `db`; writers serialize via `write_lock`.
    db: RwLock<Database>,
    write_lock: Mutex<()>,
    next_seq: AtomicU64,
    stored_bytes: AtomicU64,
    #[cfg(test)]
    clock: AtomicU64,
    epoch: AtomicU64,
    max_bytes: u64,
}

impl DiskCache {
    pub fn open(db_path: &Path, max_bytes: u64) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let db = Database::create(db_path).map_err(|e| e.to_string())?;
        let stored_bytes;
        let mut init_seq = 1u64;
        {
            let write_txn = db.begin_write().map_err(|e| e.to_string())?;
            {
                write_txn.open_table(ACCESSED).map_err(|e| e.to_string())?;
                write_txn
                    .open_table(ADJUSTMENT_PARAMS)
                    .map_err(|e| e.to_string())?;
                let table = write_txn
                    .open_table(CACHE_TABLE)
                    .map_err(|e| e.to_string())?;
                stored_bytes = table.stats().map_err(|e| e.to_string())?.stored_bytes();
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
        let cache = Self {
            stored_bytes: AtomicU64::new(stored_bytes),
            #[cfg(test)]
            clock: AtomicU64::new(0),
            db: RwLock::new(db),
            write_lock: Mutex::new(()),
            next_seq: AtomicU64::new(init_seq),
            epoch: AtomicU64::new(0),
            max_bytes: max_bytes.max(16 * 1024 * 1024),
        };
        cache.prune_expired()?;
        Ok(cache)
    }

    fn now(&self) -> u64 {
        #[cfg(test)]
        {
            let now = self.clock.load(Ordering::Relaxed);
            if now != 0 {
                return now;
            }
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    // Scan only the small sequence index at startup and on the maintenance timer.
    // Legacy sequences have no access time and are removed on the first pass.
    pub fn prune_expired(&self) -> Result<(), String> {
        let _write_guard = self.write_lock.lock();
        let db = self.db.read();
        let now = self.now();
        let victims = {
            let tx = db.begin_read().map_err(|e| e.to_string())?;
            let lru = tx.open_table(LRU_ORDER_TABLE).map_err(|e| e.to_string())?;
            let times = tx.open_table(ACCESSED).map_err(|e| e.to_string())?;
            let mut victims = Vec::new();
            for row in lru.iter().map_err(|e| e.to_string())? {
                let (seq, key) = row.map_err(|e| e.to_string())?;
                let seq = seq.value();
                if expired(
                    now,
                    times
                        .get(seq)
                        .map_err(|e| e.to_string())?
                        .map(|v| v.value()),
                ) {
                    victims.push((seq, *key.value()));
                }
            }
            victims
        };
        if victims.is_empty() {
            return Ok(());
        }
        let tx = db.begin_write().map_err(|e| e.to_string())?;
        let mut bytes = self.stored_bytes.load(Ordering::Relaxed);
        {
            let mut table = tx.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
            let mut lru = tx.open_table(LRU_ORDER_TABLE).map_err(|e| e.to_string())?;
            let mut keys = tx.open_table(KEY_SEQ_TABLE).map_err(|e| e.to_string())?;
            let mut times = tx.open_table(ACCESSED).map_err(|e| e.to_string())?;
            for (seq, key) in victims {
                lru.remove(seq).map_err(|e| e.to_string())?;
                times.remove(seq).map_err(|e| e.to_string())?;
                keys.remove(&key).map_err(|e| e.to_string())?;
                if let Some(old) = table.remove(&key).map_err(|e| e.to_string())? {
                    bytes = bytes.saturating_sub(32 + old.value().len() as u64);
                }
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        self.stored_bytes.store(bytes, Ordering::Relaxed);
        Ok(())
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

    fn adjustment_key(path: &Path, size_bytes: u64, mtime_secs: u64) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"lumaview-adjustment-params-v1");
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update(&size_bytes.to_le_bytes());
        hasher.update(&mtime_secs.to_le_bytes());
        *hasher.finalize().as_bytes()
    }

    pub fn get_adjustment_params(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
    ) -> Result<Option<AdjustmentParams>, String> {
        let key = Self::adjustment_key(path, size_bytes, mtime_secs);
        let db = self.db.read();
        let tx = db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(ADJUSTMENT_PARAMS).map_err(|e| e.to_string())?;
        let Some(value) = table.get(&key).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        serde_json::from_slice(value.value())
            .map(Some)
            .map_err(|e| e.to_string())
    }

    pub fn put_adjustment_params(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
        params: &AdjustmentParams,
    ) -> Result<(), String> {
        let key = Self::adjustment_key(path, size_bytes, mtime_secs);
        let cleaned = params.clamped();
        let _guard = self.write_lock.lock();
        let db = self.db.read();
        let tx = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = tx.open_table(ADJUSTMENT_PARAMS).map_err(|e| e.to_string())?;
            if cleaned.is_identity() {
                let _ = table.remove(&key).map_err(|e| e.to_string())?;
            } else {
                let payload = serde_json::to_vec(&cleaned).map_err(|e| e.to_string())?;
                table.insert(&key, payload.as_slice()).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn get_entry(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
    ) -> Result<Option<DiskCachedRecord>, String> {
        self.access(Self::fingerprint(path, size_bytes, mtime_secs), true)
    }

    /// Lock-free MVCC read path for foreground previews: never blocks behind background
    /// disk writes or fsync commits. Returns `(record, needs_touch)` so callers can refresh
    /// TTL/LRU asynchronously on a background thread at most once per `TOUCH_INTERVAL_SECS`.
    pub(crate) fn get_entry_readonly(
        &self,
        path: &Path,
        size_bytes: u64,
        mtime_secs: u64,
    ) -> Result<Option<(DiskCachedRecord, bool)>, String> {
        let key = Self::fingerprint(path, size_bytes, mtime_secs);
        let db = self.db.read();
        let now = self.now();
        let tx = db.begin_read().map_err(|e| e.to_string())?;
        let keys = tx.open_table(KEY_SEQ_TABLE).map_err(|e| e.to_string())?;
        let Some(seq) = keys.get(&key).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let seq = seq.value();
        let times = tx.open_table(ACCESSED).map_err(|e| e.to_string())?;
        let last = times
            .get(seq)
            .map_err(|e| e.to_string())?
            .map(|v| v.value());
        if expired(now, last) {
            return Ok(None);
        }
        let table = tx.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
        let Some(data) = table.get(&key).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let record = decode_disk_record(data.value())?;
        let needs_touch = last.is_none_or(|t| now.saturating_sub(t) >= TOUCH_INTERVAL_SECS);
        Ok(Some((record, needs_touch)))
    }

    pub fn touch(&self, path: &Path, size_bytes: u64, mtime_secs: u64) {
        if let Err(err) = self.access(Self::fingerprint(path, size_bytes, mtime_secs), false) {
            log::warn!("Disk cache touch failed: {err}");
        }
    }

    fn access(&self, key: [u8; 32], decode: bool) -> Result<Option<DiskCachedRecord>, String> {
        let _write_guard = self.write_lock.lock();
        let db = self.db.read();
        let now = self.now();
        let (seq, stale, record) = {
            let tx = db.begin_read().map_err(|e| e.to_string())?;
            let keys = tx.open_table(KEY_SEQ_TABLE).map_err(|e| e.to_string())?;
            let Some(seq) = keys.get(&key).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let seq = seq.value();
            let times = tx.open_table(ACCESSED).map_err(|e| e.to_string())?;
            let last = times
                .get(seq)
                .map_err(|e| e.to_string())?
                .map(|v| v.value());
            let stale = expired(now, last);
            if !decode && !stale && last.is_some_and(|t| now.saturating_sub(t) < TOUCH_INTERVAL_SECS)
            {
                return Ok(None);
            }
            let record = if decode && !stale {
                let table = tx.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
                let Some(data) = table.get(&key).map_err(|e| e.to_string())? else {
                    return Ok(None);
                };
                Some(decode_disk_record(data.value())?)
            } else {
                None
            };
            (seq, stale, record)
        };
        let tx = db.begin_write().map_err(|e| e.to_string())?;
        let mut removed = 0;
        {
            let mut lru = tx.open_table(LRU_ORDER_TABLE).map_err(|e| e.to_string())?;
            let mut keys = tx.open_table(KEY_SEQ_TABLE).map_err(|e| e.to_string())?;
            let mut times = tx.open_table(ACCESSED).map_err(|e| e.to_string())?;
            lru.remove(seq).map_err(|e| e.to_string())?;
            times.remove(seq).map_err(|e| e.to_string())?;
            if stale {
                keys.remove(&key).map_err(|e| e.to_string())?;
                let mut table = tx.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
                if let Some(old) = table.remove(&key).map_err(|e| e.to_string())? {
                    removed = 32 + old.value().len() as u64;
                }
            } else {
                let next = self.next_seq.fetch_add(1, Ordering::Relaxed);
                keys.insert(&key, next).map_err(|e| e.to_string())?;
                lru.insert(next, &key).map_err(|e| e.to_string())?;
                times.insert(next, now).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        self.stored_bytes.fetch_sub(removed, Ordering::Relaxed);
        Ok(record)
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
        let _write_guard = self.write_lock.lock();
        let db = self.db.read();
        // The same mutex serializes clearing and committing. A queued decode
        // may still satisfy the visible filmstrip but cannot undo a disk clear.
        if self.epoch() != epoch {
            return Ok(());
        }
        let mut bytes = self.stored_bytes.load(Ordering::Relaxed);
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
            let mut times = write_txn.open_table(ACCESSED).map_err(|e| e.to_string())?;
            if let Some(os) = old_seq {
                lru.remove(os).map_err(|e| e.to_string())?;
                times.remove(os).map_err(|e| e.to_string())?;
            }
            if let Some(old) = table
                .insert(&key, payload.as_slice())
                .map_err(|e| e.to_string())?
            {
                bytes = bytes.saturating_sub(32 + old.value().len() as u64);
            }
            bytes += 32 + payload.len() as u64;
            lru.insert(new_seq, &key).map_err(|e| e.to_string())?;
            key_seq.insert(&key, new_seq).map_err(|e| e.to_string())?;
            times
                .insert(new_seq, self.now())
                .map_err(|e| e.to_string())?;
            while bytes > self.max_bytes && table.len().map_err(|e| e.to_string())? > 1 {
                let Some((seq, victim)) = lru.pop_first().map_err(|e| e.to_string())? else {
                    break;
                };
                times.remove(seq.value()).map_err(|e| e.to_string())?;
                key_seq.remove(victim.value()).map_err(|e| e.to_string())?;
                if let Some(old) = table.remove(victim.value()).map_err(|e| e.to_string())? {
                    bytes = bytes.saturating_sub(32 + old.value().len() as u64);
                }
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        self.stored_bytes.store(bytes, Ordering::Relaxed);
        Ok(())
    }

    /// Commits a batch of thumbnail/metadata records in a single `redb` write transaction
    /// so heavy album scrubbing incurs 1 fsync per batch instead of 1 per thumbnail.
    pub(super) fn put_batch_if_current(&self, batch: &[PendingDiskWrite]) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut encoded = Vec::with_capacity(batch.len());
        for item in batch {
            if self.epoch() != item.epoch {
                continue;
            }
            let key = Self::fingerprint(&item.path, item.size_bytes, item.mtime_secs);
            let payload = encode_disk_record(
                &item.thumb_jpeg,
                &item.metadata,
                &item.histogram,
                item.sharpness,
            )?;
            encoded.push((item.epoch, key, payload));
        }
        if encoded.is_empty() {
            return Ok(());
        }
        let _write_guard = self.write_lock.lock();
        let current_epoch = self.epoch();
        encoded.retain(|(ep, _, _)| *ep == current_epoch);
        if encoded.is_empty() {
            return Ok(());
        }
        let db = self.db.read();
        let now = self.now();
        let mut bytes = self.stored_bytes.load(Ordering::Relaxed);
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
            let mut times = write_txn.open_table(ACCESSED).map_err(|e| e.to_string())?;

            for (_, key, payload) in &encoded {
                let new_seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
                let old_seq = key_seq
                    .get(key)
                    .map_err(|e| e.to_string())?
                    .map(|g| g.value());
                if let Some(os) = old_seq {
                    lru.remove(os).map_err(|e| e.to_string())?;
                    times.remove(os).map_err(|e| e.to_string())?;
                }
                if let Some(old) = table
                    .insert(key, payload.as_slice())
                    .map_err(|e| e.to_string())?
                {
                    bytes = bytes.saturating_sub(32 + old.value().len() as u64);
                }
                bytes += 32 + payload.len() as u64;
                lru.insert(new_seq, key).map_err(|e| e.to_string())?;
                key_seq.insert(key, new_seq).map_err(|e| e.to_string())?;
                times.insert(new_seq, now).map_err(|e| e.to_string())?;
            }
            while bytes > self.max_bytes && table.len().map_err(|e| e.to_string())? > 1 {
                let Some((seq, victim)) = lru.pop_first().map_err(|e| e.to_string())? else {
                    break;
                };
                times.remove(seq.value()).map_err(|e| e.to_string())?;
                key_seq.remove(victim.value()).map_err(|e| e.to_string())?;
                if let Some(old) = table.remove(victim.value()).map_err(|e| e.to_string())? {
                    bytes = bytes.saturating_sub(32 + old.value().len() as u64);
                }
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        self.stored_bytes.store(bytes, Ordering::Relaxed);
        Ok(())
    }

    pub fn entry_count(&self) -> u64 {
        let db = self.db.read();
        let Ok(read_txn) = db.begin_read() else {
            return 0;
        };
        let Ok(table) = read_txn.open_table(CACHE_TABLE) else {
            return 0;
        };
        table.len().unwrap_or(0)
    }

    pub fn clear(&self) -> Result<(), String> {
        let _write_guard = self.write_lock.lock();
        let mut db = self.db.write();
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

            let mut times = write_txn.open_table(ACCESSED).map_err(|e| e.to_string())?;
            table.retain(|_, _| false).map_err(|e| e.to_string())?;
            key_seq.retain(|_, _| false).map_err(|e| e.to_string())?;
            lru.retain(|_, _| false).map_err(|e| e.to_string())?;
            times.retain(|_, _| false).map_err(|e| e.to_string())?;
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        self.stored_bytes.store(0, Ordering::Relaxed);
        self.epoch.fetch_add(1, Ordering::Release);
        let _ = db.compact();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_adjust::AdjustmentParams;
    fn put(cache: &DiskCache, name: &str) {
        cache
            .put_entry(
                Path::new(name),
                1,
                1,
                b"jpeg",
                &PhotoMetadata::default(),
                &HistogramData::default(),
                0.,
            )
            .unwrap();
    }
    fn counts(cache: &DiskCache, n: u64) {
        let db = cache.db.read();
        let tx = db.begin_read().unwrap();
        let data = tx.open_table(CACHE_TABLE).unwrap();
        assert_eq!(data.len().unwrap(), n);
        assert_eq!(
            data.stats().unwrap().stored_bytes(),
            cache.stored_bytes.load(Ordering::Relaxed)
        );
        assert_eq!(tx.open_table(KEY_SEQ_TABLE).unwrap().len().unwrap(), n);
        assert_eq!(tx.open_table(LRU_ORDER_TABLE).unwrap().len().unwrap(), n);
        assert_eq!(tx.open_table(ACCESSED).unwrap().len().unwrap(), n);
    }

    #[test]
    fn idle_expiry_refreshes_and_removes_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::open(&dir.path().join("test.redb"), 0).unwrap();
        let at = |t| cache.clock.store(t, Ordering::Relaxed);
        let get = |name: &str| cache.get_entry(Path::new(name), 1, 1).unwrap().is_some();
        at(1);
        for name in ["cold", "read", "touch", "replace", "late"] {
            put(&cache, name);
        }
        at(TTL);
        assert!(get("read"));
        cache.touch(Path::new("touch"), 1, 1);
        put(&cache, "replace");
        at(TTL + 1);
        assert!(!get("cold"));
        cache.touch(Path::new("late"), 1, 1);
        counts(&cache, 3);
        cache.prune_expired().unwrap();
        counts(&cache, 3);
        at(2 * TTL);
        cache.prune_expired().unwrap();
        counts(&cache, 0);
    }

    #[test]
    fn startup_removes_legacy_and_expired_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.redb");
        {
            let cache = DiskCache::open(&path, 0).unwrap();
            cache.clock.store(1, Ordering::Relaxed);
            put(&cache, "stale");
            cache.clock.store(0, Ordering::Relaxed);
            put(&cache, "legacy");
            put(&cache, "fresh");
            let db = cache.db.read();
            let tx = db.begin_write().unwrap();
            tx.open_table(ACCESSED).unwrap().remove(2u64).unwrap();
            tx.commit().unwrap();
        }
        let cache = DiskCache::open(&path, 0).unwrap();
        counts(&cache, 1);
        assert!(cache.get_entry(Path::new("fresh"), 1, 1).unwrap().is_some());
        cache.clear().unwrap();
        counts(&cache, 0);
    }

    #[test]
    fn readonly_lookup_returns_hit_without_write_and_tracks_touch_interval() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::open(&dir.path().join("ro.redb"), 0).unwrap();
        cache.clock.store(100, Ordering::Relaxed);
        put(&cache, "photo");

        // Immediate readonly hit within TOUCH_INTERVAL_SECS -> needs_touch = false
        let (rec, needs_touch) = cache
            .get_entry_readonly(Path::new("photo"), 1, 1)
            .unwrap()
            .expect("readonly hit");
        assert_eq!(rec.thumb_jpeg, b"jpeg");
        assert!(!needs_touch);

        // After TOUCH_INTERVAL_SECS -> needs_touch = true, still valid
        cache.clock.store(100 + TOUCH_INTERVAL_SECS, Ordering::Relaxed);
        let (_, needs_touch) = cache
            .get_entry_readonly(Path::new("photo"), 1, 1)
            .unwrap()
            .expect("readonly hit before TTL");
        assert!(needs_touch);

        // Past TTL -> expired miss
        cache.clock.store(100 + TTL, Ordering::Relaxed);
        assert!(
            cache
                .get_entry_readonly(Path::new("photo"), 1, 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn batch_commit_persists_all_current_epoch_entries_in_one_txn() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::open(&dir.path().join("batch.redb"), 0).unwrap();
        let epoch = cache.epoch();
        let items: Vec<PendingDiskWrite> = (0..12)
            .map(|i| PendingDiskWrite {
                epoch,
                path: PathBuf::from(format!("batch_{i}.jpg")),
                size_bytes: 100 + i,
                mtime_secs: 200 + i,
                thumb_jpeg: b"jpeg-thumb".to_vec(),
                metadata: PhotoMetadata::default(),
                histogram: HistogramData::default(),
                sharpness: i as f32,
            })
            .collect();
        cache.put_batch_if_current(&items).unwrap();
        counts(&cache, 12);
        let (rec, _) = cache
            .get_entry_readonly(Path::new("batch_7.jpg"), 107, 207)
            .unwrap()
            .expect("batch entry present");
        assert_eq!(rec.sharpness, 7.0);
    }

    #[test]
    fn adjustment_params_are_persistent_and_outlive_cache_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adjust.redb");
        let photo = Path::new("photo.jpg");
        let params = AdjustmentParams {
            exposure: 1.25,
            temperature: -12.0,
            ..AdjustmentParams::default()
        };
        {
            let cache = DiskCache::open(&path, 0).unwrap();
            cache.put_adjustment_params(photo, 99, 123, &params).unwrap();
            cache.clock.store(TTL * 10, Ordering::Relaxed);
            cache.prune_expired().unwrap();
            assert_eq!(cache.get_adjustment_params(photo, 99, 123).unwrap(), Some(params.clone()));
        }
        let reopened = DiskCache::open(&path, 0).unwrap();
        assert_eq!(reopened.get_adjustment_params(photo, 99, 123).unwrap(), Some(params));
        // Identity params remove the sidecar record so unedited browsing stays zero-overhead.
        reopened
            .put_adjustment_params(photo, 99, 123, &AdjustmentParams::default())
            .unwrap();
        assert_eq!(reopened.get_adjustment_params(photo, 99, 123).unwrap(), None);
    }
}
