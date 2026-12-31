use super::*;

impl Refresher {
    pub(in super::super) const fn cached_reasons(&self) -> Option<&ReasonsCache> {
        self.reasons.as_ref()
    }
}
