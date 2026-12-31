use super::*;

impl<K: Clone + Eq + Hash> ImageCache<K> {
    pub(in super::super) fn size(&self) -> (usize, usize) {
        self.cache.with_read(|cache| (cache.len(), cache.bytes()))
    }
}
