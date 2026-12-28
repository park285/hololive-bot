use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;

use super::{Page, StatusPage};
use crate::source::Route;

const REUSE_FOR: Duration = Duration::from_secs(30);
const MAX_RECENT_PAGES: usize = 32;
const MAX_REUSABLE_BYTES: usize = 256 << 10;

struct Key {
    route: Route,
    account: String,
    cursor: Arc<str>,
}

impl Key {
    fn lists(&self, route: Route, account: &str) -> bool {
        self.route == route && self.account == account
    }

    fn matches(&self, route: Route, account: &str, cursor: &str) -> bool {
        self.lists(route, account) && self.cursor.as_ref() == cursor
    }
}

struct Flight {
    key: Key,
    expires: Instant,
    waiters: Vec<oneshot::Sender<Page>>,
}

struct Recent {
    key: Key,
    expires: Instant,
    page: Arc<StatusPage>,
}

pub(super) enum Request {
    Cached(Arc<StatusPage>),
    Joined(oneshot::Receiver<Page>),
    Start,
}

#[derive(Default)]
pub(super) struct Pages {
    active: Vec<Flight>,
    recent: VecDeque<Recent>,
}

#[cfg(test)]
impl super::Flights {
    pub fn expire_idle_pages(&self, idle: Duration) {
        self.pages().expire(Instant::now() + idle);
    }
}

impl Pages {
    fn expire(&mut self, now: Instant) {
        self.recent.retain(|entry| entry.expires > now);
    }

    pub(super) fn request(&mut self, route: Route, account: &str, cursor: &Arc<str>) -> Request {
        let now = Instant::now();
        self.expire(now);
        if let Some(entry) = self
            .recent
            .iter()
            .find(|r| r.key.matches(route, account, cursor))
        {
            return Request::Cached(Arc::clone(&entry.page));
        }
        if let Some(flight) = self
            .active
            .iter_mut()
            .find(|f| f.key.matches(route, account, cursor))
        {
            let (send, receive) = oneshot::channel();
            flight.waiters.push(send);
            return Request::Joined(receive);
        }
        if cursor.is_empty() {
            self.recent.retain(|r| !r.key.lists(route, account));
            for flight in self
                .active
                .iter_mut()
                .filter(|f| f.key.lists(route, account))
            {
                flight.expires = now;
            }
        }
        self.active.push(Flight {
            key: Key {
                route,
                account: account.to_owned(),
                cursor: Arc::clone(cursor),
            },
            expires: now + REUSE_FOR,
            waiters: Vec::new(),
        });
        Request::Start
    }

    pub(super) fn finish(
        &mut self,
        route: Route,
        account: &str,
        cursor: &str,
        success: Option<&Arc<StatusPage>>,
    ) -> Vec<oneshot::Sender<Page>> {
        let index = self
            .active
            .iter()
            .position(|f| f.key.matches(route, account, cursor))
            .expect("only the owner removes its timeline request");
        let flight = self.active.swap_remove(index);
        if let Some(page) = success
            && flight.expires > Instant::now()
            && page.encoded_len > 0
            && page.encoded_len + cursor.len() <= MAX_REUSABLE_BYTES
        {
            if self.recent.len() == MAX_RECENT_PAGES {
                self.recent.pop_front();
            }
            self.recent.push_back(Recent {
                key: flight.key,
                expires: flight.expires,
                page: Arc::clone(page),
            });
        }
        flight.waiters
    }
}
