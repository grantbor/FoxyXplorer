//! Bounded cache of decoded local OZF2 tiles. A rebuild of the map geometry
//! is one usage epoch: all tiles used by that rebuild are protected together.
use std::collections::{BTreeSet, HashMap};

pub(crate) type TileKey = (usize, usize, u32, u32);

pub(crate) const MAX_BYTES: usize = 128 * 1024 * 1024;
const TILE_BYTES: usize = ozf::TILE * ozf::TILE * 4;
pub(crate) const MAX_ENTRIES: usize = MAX_BYTES / TILE_BYTES;

pub(crate) struct TileCache<T> {
    entries: HashMap<TileKey, (Option<T>, u64)>,
    // Ordered by the last geometry rebuild that used the tile, then by key.
    recency: BTreeSet<(u64, TileKey)>,
    epoch: u64,
    limit: usize,
}

impl<T: Clone> TileCache<T> {
    pub(crate) fn new() -> Self {
        Self::with_limit(MAX_ENTRIES)
    }

    fn with_limit(limit: usize) -> Self {
        Self { entries: HashMap::new(), recency: BTreeSet::new(), epoch: 0, limit }
    }

    pub(crate) fn begin_view(&mut self) {
        if self.epoch == u64::MAX {
            self.clear();
        }
        self.epoch += 1;
    }

    // The outer Option is a cache miss; the inner None is a cached read error.
    pub(crate) fn get(&mut self, key: TileKey) -> Option<Option<T>> {
        let (value, last) = self.entries.get_mut(&key)?;
        if *last != self.epoch {
            self.recency.remove(&(*last, key));
            *last = self.epoch;
            self.recency.insert((self.epoch, key));
        }
        Some(value.clone())
    }

    pub(crate) fn insert(&mut self, key: TileKey, value: Option<T>) {
        if let Some((_, previous)) = self.entries.insert(key, (value, self.epoch)) {
            self.recency.remove(&(previous, key));
        }
        self.recency.insert((self.epoch, key));
    }

    /// Evict old entries only after the entire view has been drawn. Never
    /// evict a tile needed by the current geometry, even in an unusually large
    /// viewport. Failed reads count toward the entry limit as well.
    pub(crate) fn finish_view(&mut self) -> usize {
        let mut removed = 0;
        while self.entries.len() > self.limit {
            let Some(&(last, key)) = self.recency.first() else { break; };
            if last == self.epoch { break; }
            self.recency.remove(&(last, key));
            self.entries.remove(&key);
            removed += 1;
        }
        removed
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.recency.clear();
        self.epoch = 0;
    }

    pub(crate) fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.entries.values().filter(|(v, _)| v.is_some()).count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(x: u32) -> TileKey { (0, 0, x, 0) }

    #[test]
    fn ozf_cache_evicts_least_recent_view_first() {
        let mut cache = TileCache::with_limit(3);
        cache.begin_view();
        cache.insert(key(1), Some(1));
        cache.insert(key(2), Some(2));
        assert_eq!(cache.finish_view(), 0);
        cache.begin_view();
        assert_eq!(cache.get(key(1)), Some(Some(1)));
        cache.insert(key(3), Some(3));
        cache.finish_view();
        cache.begin_view();
        cache.insert(key(4), Some(4));
        assert_eq!(cache.finish_view(), 1);
        assert_eq!(cache.get(key(2)), None);
        assert_eq!(cache.get(key(1)), Some(Some(1)));
        assert_eq!(cache.stats(), (3, 3));
    }

    #[test]
    fn ozf_cache_protects_large_view_then_trims_on_next_view() {
        let mut cache = TileCache::with_limit(2);
        cache.begin_view();
        for n in 0..4 { cache.insert(key(n), Some(n)); }
        assert_eq!(cache.finish_view(), 0);
        assert_eq!(cache.stats(), (4, 4));
        cache.begin_view();
        assert_eq!(cache.get(key(3)), Some(Some(3)));
        assert_eq!(cache.finish_view(), 2);
        assert_eq!(cache.get(key(3)), Some(Some(3)));
        assert_eq!(cache.stats(), (2, 2));
    }

    #[test]
    fn ozf_cache_bounds_failed_reads_and_clears_all_state() {
        let mut cache = TileCache::<u32>::with_limit(1);
        cache.begin_view();
        cache.insert(key(1), None);
        assert_eq!(cache.get(key(1)), Some(None));
        cache.finish_view();
        cache.begin_view();
        cache.insert(key(2), Some(2));
        assert_eq!(cache.finish_view(), 1);
        assert_eq!(cache.get(key(1)), None);
        cache.clear();
        assert_eq!(cache.stats(), (0, 0));
        assert!(cache.recency.is_empty());
        cache.begin_view();
        cache.insert(key(1), Some(9));
        assert_eq!(cache.get(key(1)), Some(Some(9)));
        assert_eq!(cache.finish_view(), 0);
    }
}
