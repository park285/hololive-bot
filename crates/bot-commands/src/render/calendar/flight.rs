use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOutcome};
use hololive_shared::panicguard;
use tokio::time::Instant;

use super::{CalendarError, CalendarKey, Inner, Plan, Rendered};
use crate::render::draw::{Demand, Priority, RenderFlights};
use crate::render::metrics::{CacheName, Outcome, Path};
use crate::render::photos::CachePolicy;

#[derive(Clone, Debug)]
pub(in crate::render) struct Done {
    pub(in crate::render) image: Bytes,
    pub(in crate::render) rendered: bool,
    pub(in crate::render) stored: bool,
}

pub(super) type Flights = RenderFlights<CalendarKey, Result<Done, CalendarError>>;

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
    pub(in crate::render) async fn coalesced(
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
        let (_, wait) = self.flights.start(key.clone(), priority, |demand| {
            let inner = Arc::clone(self);
            async move {
                panicguard::guard("calendar-render", inner.render_once(&key, &plan, &demand))
                    .await
                    .unwrap_or(Err(CalendarError::Panicked))
            }
        });
        let (done, shared) = match wait.await {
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
            self.cache.complete_image(key)
        } else {
            self.cache.get_quiet(key)
        };
        if let Some(image) = cached {
            return Ok(Done {
                image,
                rendered: false,
                stored: false,
            });
        }
        let start = self.generations.current(&key.scope);
        let rendered = self.render_page(key, plan, demand).await?;
        let stored = self.store(key, &rendered, start);
        Ok(Done {
            image: rendered.image,
            rendered: true,
            stored,
        })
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
            let loader = self.photos.on(&self.draw.executor, demand, &self.metrics);
            Arc::new(loader.fetch(&urls, truncated).await)
        };
        let policy = if plan.global_truncated {
            CachePolicy::Uncacheable
        } else {
            fetched.policy
        };
        let page = self.page(key.scope, plan, &fetched);
        let png = self
            .draw
            .run("calendar-draw", demand, move |draw| draw.draw(&page))
            .await
            .map_err(|offloaded| match offloaded {
                panicguard::Offloaded::Panicked(_) => CalendarError::Panicked,
                panicguard::Offloaded::Cancelled => CalendarError::Abandoned,
            })?
            .map_err(|e| CalendarError::Draw(Arc::new(e)))?;
        Ok(Rendered {
            image: Bytes::from(png.into_boxed_slice()),
            policy,
        })
    }

    fn store(&self, key: &CalendarKey, rendered: &Rendered, start: u64) -> bool {
        if rendered.policy == CachePolicy::Uncacheable {
            return false;
        }
        if self.generations.is_stale(&key.scope, start) {
            self.metrics.stale_skip(CacheName::Calendar);
            return false;
        }
        if rendered.policy == CachePolicy::Complete {
            self.cache.put(key, &rendered.image, start)
        } else {
            self.cache.put_incomplete(key, &rendered.image, start)
        }
    }
}
