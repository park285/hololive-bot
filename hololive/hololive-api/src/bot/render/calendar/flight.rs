use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOptions, FlightOutcome, SingleFlight};
use hololive_shared::panicguard;
use tokio::time::Instant;

use super::{CalendarError, CalendarKey, Inner, Plan, Rendered};
use crate::bot::render::cache::Album;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::generation::Commit;
use crate::bot::render::metrics::{CacheName, Lookup, Outcome, Path, Tier};
use crate::bot::render::photos::CachePolicy;
use crate::bot::render::record;

#[derive(Clone, Debug)]
pub(in crate::bot::render) struct Done {
    pub(in crate::bot::render) pages: Album,
    pub(in crate::bot::render) rendered: bool,
    pub(in crate::bot::render) stored: bool,
}

pub(super) type Flights = SingleFlight<CalendarKey, Result<Done, CalendarError>>;

const fn outcome(shared: bool, rendered: bool) -> Outcome {
    if shared {
        Outcome::Coalesced
    } else if rendered {
        Outcome::Rendered
    } else {
        Outcome::Hit
    }
}

const fn flight_error(error: FlightError) -> CalendarError {
    match error {
        FlightError::Panicked => CalendarError::Panicked,
        FlightError::Abandoned | FlightError::TimedOut => CalendarError::Abandoned,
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
        let priority = match path {
            Path::Request => Priority::Request,
            Path::Prewarm => Priority::Prewarm,
        };
        let demand = self.draw.demand(&key, priority);
        let inner = Arc::clone(self);
        let task_key = key.clone();
        let waited = self
            .flights
            .run(
                key,
                FlightOptions::abort_when_abandoned(),
                move || async move {
                    panicguard::guard(
                        "calendar-render",
                        inner.render_once(&task_key, &plan, &demand),
                    )
                    .await
                    .unwrap_or(Err(CalendarError::Panicked))
                },
            )
            .await;
        let (done, shared) = match waited {
            Ok(FlightOutcome {
                value: Ok(done),
                coalesced,
            }) => (done, coalesced),
            Ok(FlightOutcome {
                value: Err(error), ..
            }) => {
                self.record(path, Outcome::Error, started);
                return Err(error);
            }
            Err(error) => {
                self.record(path, Outcome::Error, started);
                return Err(flight_error(error));
            }
        };
        self.record(path, outcome(shared, done.rendered), started);
        Ok((done, shared))
    }

    async fn render_once(
        &self,
        key: &CalendarKey,
        plan: &Plan,
        demand: &Demand,
    ) -> Result<Done, CalendarError> {
        let cached = if plan.path == Path::Prewarm {
            self.cache.durable_pages(key)
        } else {
            self.cache.get_quiet(key)
        };
        if let Some(pages) = cached {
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
        let rendered = self.render_page(key, plan, demand).await?;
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

    async fn render_page(
        &self,
        key: &CalendarKey,
        plan: &Plan,
        demand: &Demand,
    ) -> Result<Rendered, CalendarError> {
        let fetched = if let Some(fetched) = &plan.prefetched {
            Arc::clone(fetched)
        } else {
            let (urls, truncated) = super::unique_photo_urls(&plan.entries, super::MAX_FETCHES);
            let loader = self.photos.on(&self.draw.executor, demand);
            Arc::new(loader.fetch(&urls, truncated).await)
        };
        let policy = if plan.global_truncated {
            CachePolicy::UNCACHEABLE
        } else {
            fetched.policy
        };
        let page = self.page(key.scope, plan, &fetched);
        let jpeg = self
            .draw
            .run("calendar-draw", demand, move |draw| draw.draw(&page))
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
                if policy.memory && policy.disk {
                    self.cache.put(key, &rendered.pages, start);
                } else if policy.memory {
                    self.cache.put_memory_only(key, &rendered.pages, start);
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
