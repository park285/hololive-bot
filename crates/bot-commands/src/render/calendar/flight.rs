use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOutcome};
use hololive_shared::panicguard;
use tokio::time::Instant;

use super::{CalendarError, CalendarKey, Inner, Plan};
use crate::render::cache::Put;
use crate::render::draw::{Demand, Priority, RenderFlights};
use crate::render::metrics::{CacheName, Outcome, Path};
use crate::render::photos::{CachePolicy, Fetched};

#[derive(Clone, Debug)]
pub(in crate::render) struct Done {
    pub(in crate::render) image: Bytes,
    pub(in crate::render) rendered: bool,
    pub(in crate::render) stored: bool,
    provisional: bool,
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
        let (done, shared) = loop {
            let (_, wait) = self.flights.start(key.clone(), priority, |demand| {
                let (inner, key, plan) = (Arc::clone(self), key.clone(), plan.clone());
                async move {
                    panicguard::guard("calendar-render", inner.render_once(&key, &plan, &demand))
                        .await
                        .unwrap_or(Err(CalendarError::Panicked))
                }
            });
            match wait.await {
                Ok(FlightOutcome {
                    value: Ok(done), ..
                }) if path == Path::Request && done.provisional => {}
                Ok(FlightOutcome {
                    value: Ok(done),
                    coalesced,
                }) => break (done, coalesced),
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
        let ahead = plan.path == Path::Prewarm;
        if !ahead && let Some(image) = self.cache.get_quiet(key) {
            return Ok(Done {
                image,
                rendered: false,
                stored: false,
                provisional: false,
            });
        }
        let start = self.generations.current(&key.scope);
        let fetched = self.page_photos(plan, demand).await;
        let missing_photos = fetched.missing_photos();
        let provisional = ahead && missing_photos > 0;
        if let Some(image) = self.cache.image_missing_at_most(key, missing_photos) {
            if !ahead && fetched.policy != CachePolicy::Uncacheable {
                self.cache.confirm(key);
            }
            return Ok(Done {
                image,
                rendered: false,
                stored: false,
                provisional,
            });
        }
        let image = self.draw_page(key, plan, &fetched, demand).await?;
        let stored = fetched.policy != CachePolicy::Uncacheable
            && self.store(&Put {
                key,
                image: &image,
                generation: start,
                missing_photos,
                provisional,
            });
        Ok(Done {
            image,
            rendered: true,
            stored,
            provisional,
        })
    }

    async fn page_photos(&self, plan: &Plan, demand: &Demand) -> Arc<Fetched> {
        if let Some(fetched) = &plan.prefetched {
            return Arc::clone(fetched);
        }
        let (urls, truncated) = super::unique_photo_urls(&plan.entries, super::MAX_FETCHES);
        let loader = self.photos.on(&self.draw.executor, demand, &self.metrics);
        Arc::new(loader.fetch(&urls, truncated).await)
    }

    async fn draw_page(
        &self,
        key: &CalendarKey,
        plan: &Plan,
        fetched: &Fetched,
        demand: &Demand,
    ) -> Result<Bytes, CalendarError> {
        let page = self.page(key.scope, plan, fetched);
        let png = self
            .draw
            .run("calendar-draw", demand, move |draw| draw.draw(&page))
            .await
            .map_err(|offloaded| match offloaded {
                panicguard::Offloaded::Panicked(_) => CalendarError::Panicked,
                panicguard::Offloaded::Cancelled => CalendarError::Abandoned,
            })?
            .map_err(|e| CalendarError::Draw(Arc::new(e)))?;
        Ok(Bytes::from(png.into_boxed_slice()))
    }

    fn store(&self, put: &Put<'_, CalendarKey>) -> bool {
        if self.generations.is_stale(&put.key.scope, put.generation) {
            self.metrics.stale_skip(CacheName::Calendar);
            return false;
        }
        self.cache.insert(put)
    }
}
