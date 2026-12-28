//! L1 GPU VRAM sliding-window slot manager with bounded eviction queue for safe UI-thread texture release.

use std::collections::{HashMap, VecDeque};

const MAX_EVICTION_QUEUE: usize = 64;

pub struct VramWindow<T> {
    capacity: usize,
    entries: HashMap<usize, T>,
    order: VecDeque<usize>,
    evicted: VecDeque<T>,
}

impl<T> VramWindow<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(2),
            entries: HashMap::new(),
            order: VecDeque::new(),
            evicted: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&mut self, index: usize) -> Option<&T> {
        if self.entries.contains_key(&index) {
            if let Some(pos) = self.order.iter().position(|&k| k == index) {
                self.order.remove(pos);
                self.order.push_back(index);
            }
            self.entries.get(&index)
        } else {
            None
        }
    }

    pub fn insert(&mut self, index: usize, value: T) {
        if let Some(old) = self.entries.insert(index, value) {
            self.push_evicted(old);
            self.order.retain(|&k| k != index);
        }
        self.order.push_back(index);

        while self.entries.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old_val) = self.entries.remove(&oldest) {
                self.push_evicted(old_val);
            }
        }
    }

    pub fn clear(&mut self) {
        let drained: Vec<T> = self.entries.drain().map(|(_, v)| v).collect();
        for v in drained {
            self.push_evicted(v);
        }
        self.order.clear();
    }

    pub fn drain_evicted(&mut self) -> Vec<T> {
        self.evicted.drain(..).collect()
    }

    fn push_evicted(&mut self, val: T) {
        if self.evicted.len() >= MAX_EVICTION_QUEUE {
            self.evicted.pop_front();
        }
        self.evicted.push_back(val);
    }
}
