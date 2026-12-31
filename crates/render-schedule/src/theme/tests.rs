use super::*;

impl Backgrounds {
    pub fn stats(&self) -> (usize, usize) {
        self.0.with_read(|cache| (cache.len(), cache.bytes()))
    }

    pub fn entry_bytes(&self, key: Theme) -> Option<usize> {
        self.0.peek_with(&key, |backdrop| backdrop.bytes())
    }
}
