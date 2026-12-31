use super::*;

impl Waiter {
    pub const fn current(&self) -> Duration {
        self.current
    }
}
