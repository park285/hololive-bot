use super::*;

impl super::super::Flights {
    pub fn expire_idle_pages(&self, idle: Duration) {
        self.pages().expire(Instant::now() + idle);
    }
}
