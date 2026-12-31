//! L2 High-capacity byte-budgeted RAM LRU cache for decoded display frames.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use lumaview_codec::DecodedFrame;

use crate::CacheKey;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryCacheStats {
    pub entry_count: usize,
    pub used_bytes: usize,
    pub budget_bytes: usize,
    pub hits: u64,
    pub misses: u64,
}

impl MemoryCacheStats {
    pub fn hit_rate_percent(&self) -> f32 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            (self.hits as f32 / total as f32) * 100.0
        }
    }
}

pub struct MemoryCache {
    entries: HashMap<CacheKey, Arc<DecodedFrame>>,
    order: VecDeque<CacheKey>,
    used_bytes: usize,
    budget_bytes: usize,
    pinned: Option<CacheKey>,
    hits: u64,
    misses: u64,
}

impl MemoryCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            used_bytes: 0,
            budget_bytes: budget_bytes.max(16 * 1024),
            pinned: None,
            hits: 0,
            misses: 0,
        }
    }

    pub fn set_pinned(&mut self, key: Option<CacheKey>) {
        self.pinned = key;
    }

    pub fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes.max(16 * 1024);
        self.evict_to_budget();
    }

    pub fn get(&mut self, key: &CacheKey) -> Option<Arc<DecodedFrame>> {
        if let Some(frame) = self.entries.get(key).cloned() {
            self.hits += 1;
            self.touch(key);
            Some(frame)
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn peek(&self, key: &CacheKey) -> Option<Arc<DecodedFrame>> {
        self.entries.get(key).cloned()
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn insert(&mut self, key: CacheKey, frame: Arc<DecodedFrame>) {
        let bytes = frame.byte_len();
        if let Some(old) = self.entries.insert(key.clone(), frame) {
            self.used_bytes = self.used_bytes.saturating_sub(old.byte_len());
            self.order.retain(|k| k != &key);
        }
        self.used_bytes += bytes;
        self.order.push_back(key);
        self.evict_to_budget();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.used_bytes = 0;
    }

    pub fn stats(&self) -> MemoryCacheStats {
        MemoryCacheStats {
            entry_count: self.entries.len(),
            used_bytes: self.used_bytes,
            budget_bytes: self.budget_bytes,
            hits: self.hits,
            misses: self.misses,
        }
    }

    fn touch(&mut self, key: &CacheKey) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
    }

    fn evict_to_budget(&mut self) {
        let mut attempts = 0usize;
        let max_attempts = self.order.len().saturating_add(2);
        while self.used_bytes > self.budget_bytes
            && !self.order.is_empty()
            && attempts < max_attempts
        {
            attempts += 1;
            let Some(candidate) = self.order.pop_front() else {
                break;
            };
            if self.pinned.as_ref() == Some(&candidate) {
                self.order.push_back(candidate);
                continue;
            }
            if let Some(removed) = self.entries.remove(&candidate) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.byte_len());
            }
        }
    }
}
