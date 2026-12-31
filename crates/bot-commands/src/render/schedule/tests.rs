use super::*;

impl Schedule {
    pub(in super::super) fn generation(&self, channel_id: &str) -> u64 {
        self.inner.generations.current(&channel_id.to_owned())
    }
}
