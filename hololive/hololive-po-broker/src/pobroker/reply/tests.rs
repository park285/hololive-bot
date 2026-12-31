use super::*;

impl Reply {
    pub(in super::super) fn delivered(mut self) -> (StatusCode, Bytes) {
        self.lost.disarm();
        (self.status, self.body)
    }
}
