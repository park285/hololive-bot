use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use bytes::Bytes;
use hololive_shared::panicguard;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::{CalendarError, CalendarKey, Inner, Plan, Rendered};
use crate::bot::render::cache::Album;
use crate::bot::render::generation::Commit;
use crate::bot::render::metrics::{CacheName, Lookup, Outcome, Path, Tier};
use crate::bot::render::photos::CachePolicy;
use crate::bot::render::record;

type Shared = Option<Result<Done, CalendarError>>;

#[derive(Clone, Debug)]
pub(in crate::bot::render) struct Done {
    pub(in crate::bot::render) pages: Album,
    pub(in crate::bot::render) rendered: bool,
    pub(in crate::bot::render) stored: bool,
}

struct Call {
    id: u64,
    rx: watch::Receiver<Shared>,
    waiters: usize,
    abort: AbortHandle,
}

#[derive(Default)]
pub(in crate::bot::render) struct Flights {
    next: u64,
    calls: HashMap<CalendarKey, Call>,
}

struct Waiter {
    inner: Arc<Inner>,
    key: CalendarKey,
    id: u64,
    rx: watch::Receiver<Shared>,
    done: bool,
}

impl Waiter {
    async fn wait(mut self) -> Result<Done, CalendarError> {
        let result = match self.rx.wait_for(Option::is_some).await {
            Ok(value) => value.clone().unwrap_or(Err(CalendarError::Abandoned)),
            Err(_) => Err(CalendarError::Abandoned),
        };
        self.done = true;
        result
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut flights = self
            .inner
            .flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(call) = flights.calls.get_mut(&self.key).filter(|c| c.id == self.id) else {
            return;
        };
        call.waiters -= 1;
        if call.waiters == 0 {
            call.abort.abort();
            flights.calls.remove(&self.key);
        }
    }
}

const fn outcome(shared: bool, rendered: bool) -> Outcome {
    if shared {
        Outcome::Coalesced
    } else if rendered {
        Outcome::Rendered
    } else {
        Outcome::Hit
    }
}

impl Inner {
    pub(in crate::bot::render) async fn coalesced(
        self: &Arc<Self>,
        key: CalendarKey,
        plan: Plan,
        started: Instant,
    ) -> Result<(Done, bool), CalendarError> {
        let path = plan.path;
        let (waiter, shared) = self.acquire(key, plan);
        match waiter.wait().await {
            Ok(done) => {
                self.record(path, outcome(shared, done.rendered), started);
                Ok((done, shared))
            }
            Err(error) => {
                self.record(path, Outcome::Error, started);
                Err(error)
            }
        }
    }

    fn acquire(self: &Arc<Self>, key: CalendarKey, plan: Plan) -> (Waiter, bool) {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(call) = flights.calls.get_mut(&key) {
            call.waiters += 1;
            let waiter = self.waiter(key, call.id, call.rx.clone());
            return (waiter, true);
        }
        flights.next += 1;
        let id = flights.next;
        let (tx, rx) = watch::channel(None);
        let (inner, task_key) = (Arc::clone(self), key.clone());
        let task = tokio::spawn(async move {
            let result = panicguard::guard("calendar-render", inner.render_once(&task_key, &plan))
                .await
                .unwrap_or(Err(CalendarError::Panicked));
            inner.finish(&task_key, id);
            tx.send_replace(Some(result));
        });
        let abort = task.abort_handle();
        flights.calls.insert(
            key.clone(),
            Call {
                id,
                rx: rx.clone(),
                waiters: 1,
                abort,
            },
        );
        (self.waiter(key, id, rx), false)
    }

    fn waiter(self: &Arc<Self>, key: CalendarKey, id: u64, rx: watch::Receiver<Shared>) -> Waiter {
        Waiter {
            inner: Arc::clone(self),
            key,
            id,
            rx,
            done: false,
        }
    }

    fn finish(&self, key: &CalendarKey, id: u64) {
        let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
        if flights.calls.get(key).is_some_and(|c| c.id == id) {
            flights.calls.remove(key);
        }
    }

    async fn render_once(&self, key: &CalendarKey, plan: &Plan) -> Result<Done, CalendarError> {
        if let Some(pages) = self.cache.get_quiet(key) {
            return Ok(Done {
                pages,
                rendered: false,
                stored: false,
            });
        }
        let start = self.generations.current(&key.scope);
        if !plan.skip_shared_read
            && let Some(pages) = self.shared_pages(key, plan.path).await
        {
            if !self.generations.is_stale(&key.scope, start) {
                self.cache.put(key, &pages, start);
            }
            return Ok(Done {
                pages,
                rendered: false,
                stored: false,
            });
        }
        let rendered = self.render_page(key, plan).await?;
        let stored = self.store(key, &rendered, start).await;
        Ok(Done {
            pages: rendered.pages,
            rendered: true,
            stored,
        })
    }

    pub(in crate::bot::render) async fn shared_pages(
        &self,
        key: &CalendarKey,
        path: Path,
    ) -> Option<Album> {
        if !self.shared.enabled() {
            return None;
        }
        let pages = self
            .shared
            .read(&key.album_key())
            .await
            .and_then(|r| record::open(r, &key.record_hash()));
        let result = if pages.is_some() {
            Lookup::Hit
        } else {
            Lookup::Miss
        };
        self.metrics
            .lookup((CacheName::Calendar, Tier::Shared, path, result));
        pages
    }

    async fn render_page(&self, key: &CalendarKey, plan: &Plan) -> Result<Rendered, CalendarError> {
        let fetched = if let Some(fetched) = &plan.prefetched {
            Arc::clone(fetched)
        } else {
            let (urls, truncated) = super::unique_photo_urls(&plan.entries, super::MAX_FETCHES);
            Arc::new(self.photos.fetch(&urls, truncated).await)
        };
        let policy = if plan.global_truncated {
            CachePolicy::UNCACHEABLE
        } else {
            fetched.policy
        };
        let page = self.page(key.scope, plan, &fetched);
        let draw = Arc::clone(&self.draw);
        let jpeg = self
            .serial
            .run("calendar-draw", move || draw.draw(&page))
            .await
            .map_err(|offloaded| match offloaded {
                panicguard::Offloaded::Panicked(_) => CalendarError::Panicked,
                panicguard::Offloaded::Cancelled => CalendarError::Abandoned,
            })?
            .map_err(|e| CalendarError::Draw(Arc::new(e)))?;
        Ok(Rendered {
            pages: vec![Bytes::from(jpeg)],
            policy,
        })
    }

    async fn store(&self, key: &CalendarKey, rendered: &Rendered, start: u64) -> bool {
        let policy = rendered.policy;
        if record::encoded_size(&rendered.pages).is_none() || (!policy.memory && !policy.disk) {
            return false;
        }
        let shared_key = key.album_key();
        let encoded = (policy.disk && self.shared.enabled())
            .then(|| record::encode(&key.record_hash(), &rendered.pages))
            .flatten();
        let commit = Commit {
            scope: &key.scope,
            shared_key: &shared_key,
            generation: start,
            content_version: 0,
        };
        let committed = self
            .generations
            .commit(commit, || async {
                if policy.memory {
                    self.cache.put(key, &rendered.pages, start);
                }
                if let Some(encoded) = &encoded {
                    self.shared.write(&shared_key, encoded).await;
                }
            })
            .await;
        if !committed {
            self.metrics.stale_skip(CacheName::Calendar);
        }
        committed
    }
}
