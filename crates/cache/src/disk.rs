//! L3 Persistent local NVMe disk cache backed by `redb` with `blake3` fingerprinting.

use std::fs;
use std::path::Path;

use lumaview_codec::analyze::HistogramData;
use lumaview_codec::metadata::PhotoMetadata;
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};

const CACHE_TABLE: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("lumaview_entries_v1");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiskCachedRecord {
    pub thumb_jpeg: Vec<u8>,
    pub metadata: PhotoMetadata,
    pub histogram: HistogramData,
    pub sharpness: f32,
}

pub struct DiskCache {
    db: Database,
    max_bytes: u64,
}

impl DiskCache {
    pub fn open(db_path: &Path, max_bytes: u64) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let db = Database::create(db_path).map_err(|e| e.to_string())?;
        // Ensure table exists
        let write_txn = db.begin_write().map_err(|e| e.to_string())?;
        {
            let _ = write_txn.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        Ok(Self {
            db,
            max_bytes: max_bytes.max(16 * 1024 * 1024),
        })
    }

    pub fn fingerprint(path: &Path, size_bytes: u64, mtime_secs: u64) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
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
        let read_txn = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = read_txn.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
        let Some(guard) = table.get(&key).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let rec: DiskCachedRecord =
            serde_json::from_slice(guard.value()).map_err(|e| e.to_string())?;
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
        let key = Self::fingerprint(path, size_bytes, mtime_secs);
        let record = DiskCachedRecord {
            thumb_jpeg: thumb_jpeg.to_vec(),
            metadata: metadata.clone(),
            histogram: histogram.clone(),
            sharpness,
        };
        let payload = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        let write_txn = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = write_txn.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
            let _ = table.insert(&key, payload.as_slice());

            // Lightweight cap guard: prune oldest entries if table grows huge
            let stats = table.stats().map_err(|e| e.to_string())?;
            if stats.stored_bytes() > self.max_bytes {
                let mut to_remove = Vec::new();
                if let Ok(iter) = table.iter() {
                    for item in iter.take(64).flatten() {
                        to_remove.push(*item.0.value());
                    }
                }
                for old_k in to_remove {
                    let _ = table.remove(&old_k);
                }
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn entry_count(&self) -> u64 {
        let Ok(read_txn) = self.db.begin_read() else { return 0 };
        let Ok(table) = read_txn.open_table(CACHE_TABLE) else { return 0 };
        table.len().unwrap_or(0)
    }

    pub fn clear(&self) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = write_txn.open_table(CACHE_TABLE).map_err(|e| e.to_string())?;
            let keys: Vec<[u8; 32]> = table
                .iter()
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|(k, _)| *k.value())
                .collect();
            for k in keys {
                let _ = table.remove(&k);
            }
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        Ok(())
    }
}
