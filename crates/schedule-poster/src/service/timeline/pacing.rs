use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::{Instant, sleep_until};

use crate::metrics::{Metrics, TimelineEvent, TimelineTask};

#[cfg(test)]
mod tests;

const FAILURE_WINDOW: Duration = Duration::from_secs(30);
const SLOWDOWN: Duration = Duration::from_secs(30);
const SPACING: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Pacing {
    pressure: Mutex<Pressure>,
    turn: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Pressure {
    last_failure: Option<(String, Instant)>,
    window: Option<Window>,
}

struct Window {
    until: Instant,
    next: Instant,
}

impl Pressure {
    fn failed(&mut self, account: &str, now: Instant) -> bool {
        let Some((last, at)) = &mut self.last_failure else {
            self.last_failure = Some((account.to_owned(), now));
            return false;
        };
        let common = last != account && now.duration_since(*at) < FAILURE_WINDOW;
        *at = now;
        if last != account {
            account.clone_into(last);
        }
        if !common {
            return false;
        }
        if let Some(window) = &mut self.window
            && window.until > now
        {
            window.until = now + SLOWDOWN;
            return false;
        }
        self.window = Some(Window {
            until: now + SLOWDOWN,
            next: now + SPACING,
        });
        true
    }

    fn admit(&mut self, now: Instant) -> Option<Instant> {
        let window = self.window.as_mut()?;
        if now >= window.until {
            self.window = None;
            return None;
        }
        if now < window.next {
            return Some(window.next.min(window.until));
        }
        window.next = now + SPACING;
        None
    }
}

impl Pacing {
    pub(super) fn failed(&self, account: &str) -> bool {
        self.pressure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .failed(account, Instant::now())
    }

    fn admit(&self) -> Option<Instant> {
        self.pressure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(Instant::now())
    }

    pub(super) async fn wait(&self, metrics: &Metrics, task: TimelineTask, deadline: Instant) {
        let _turn = self.turn.lock().await;
        let mut delayed = false;
        while Instant::now() < deadline
            && let Some(wake) = self.admit()
        {
            if !delayed {
                metrics.timeline_event(task, TimelineEvent::Throttled);
                delayed = true;
            }
            sleep_until(wake.min(deadline)).await;
        }
    }
}
