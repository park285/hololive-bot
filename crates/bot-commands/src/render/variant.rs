use std::hash::{BuildHasher, RandomState};
use std::sync::{Mutex, PoisonError};

use cache::sieve::{Limits, SieveCache};

const MAX_VARIANT_SCOPES: usize = 4096;

pub(super) type IndexFn = fn(usize) -> usize;

pub(super) struct VariantPicker<T> {
    last: Mutex<SieveCache<String, T>>,
    index: IndexFn,
}

pub(super) fn random_index(n: usize) -> usize {
    let draw = RandomState::new().hash_one(n);
    usize::try_from(draw % n.max(1) as u64).unwrap_or(0)
}

impl<T: Copy + Eq> VariantPicker<T> {
    pub(super) fn new(index: IndexFn) -> Self {
        Self {
            last: Mutex::new(SieveCache::new(Limits::entries(MAX_VARIANT_SCOPES))),
            index,
        }
    }

    pub(super) fn pick(&self, scope: &str, pool: &[T]) -> Option<T> {
        if pool.is_empty() {
            return None;
        }
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = last.get(scope).copied();
        let candidates: Vec<T> = pool
            .iter()
            .copied()
            .filter(|v| Some(*v) != previous)
            .collect();
        let candidates = if candidates.is_empty() {
            pool.to_vec()
        } else {
            candidates
        };
        let choice = candidates[(self.index)(candidates.len()).min(candidates.len() - 1)];
        let _ = last.insert(scope.to_owned(), choice);
        Some(choice)
    }
}
