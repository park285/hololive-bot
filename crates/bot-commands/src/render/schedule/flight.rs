use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOutcome};
use hololive_api_shared::scheduleposter::PublishedSchedule;
use hololive_shared::panicguard;
use hololive_store::member::Member;
use tokio::time::Instant;

use super::{Inner, ScheduleError, ScheduleKey, card};
use crate::render::draw::{Demand, Priority, RenderFlights};
use crate::render::generation::Commit;
use crate::render::metrics::{CacheName, Outcome, Path};
use crate::render::photos::{FETCH_BUDGET, Fetched};
use crate::render::record;

#[derive(Clone, Debug)]
pub(in crate::render) struct Done {
    image: Bytes,
    rendered: bool,
    stored: bool,
}

pub(super) type Flights = RenderFlights<String, Result<Done, ScheduleError>>;

struct Job {
    key: ScheduleKey,
    member: Member,
    schedule: PublishedSchedule,
    highlight: Vec<i64>,
    prefetched: Option<Arc<Fetched>>,
    path: Path,
}

pub(in crate::render) struct At<'a> {
    pub(in crate::render) channel: &'a String,
    pub(in crate::render) start: u64,
    pub(in crate::render) path: Path,
}

const fn outcome(coalesced: bool, rendered: bool) -> Outcome {
    if coalesced {
        Outcome::Coalesced
    } else if rendered {
        Outcome::Rendered
    } else {
        Outcome::Hit
    }
}

fn draw_error(error: hololive_render_schedule::RenderError) -> ScheduleError {
    match error {
        hololive_render_schedule::RenderError::Budget => ScheduleError::Budget,
        other => ScheduleError::Draw(Arc::new(other)),
    }
}

const fn flight_error(error: FlightError) -> ScheduleError {
    match error {
        FlightError::TimedOut => ScheduleError::Timeout,
        FlightError::Panicked => ScheduleError::Panicked,
        FlightError::Abandoned => ScheduleError::Abandoned,
    }
}

impl Inner {
    fn record(&self, path: Path, outcome: Outcome, started: Instant) {
        self.metrics
            .duration((CacheName::Schedule, path, outcome), started.elapsed());
    }

    pub(super) async fn flight(
        self: &Arc<Self>,
        key: ScheduleKey,
        member: &Member,
        schedule: &PublishedSchedule,
        highlight: Vec<i64>,
        prefetched: Option<&Arc<Fetched>>,
        priority: Priority,
    ) -> Result<(Bytes, bool), ScheduleError> {
        let started = Instant::now();
        let (path, cached) = if priority == Priority::Prewarm {
            (Path::Prewarm, self.cache.get_quiet(&key))
        } else {
            (Path::Request, self.cache.get(&key, Path::Request))
        };
        if let Some(image) = cached {
            self.record(path, Outcome::Hit, started);
            return Ok((image, false));
        }
        let (_, wait) = self.flights.start(key.text(), priority, |demand| {
            let inner = Arc::clone(self);
            let job = Job {
                key,
                member: member.clone(),
                schedule: schedule.clone(),
                highlight,
                prefetched: prefetched.cloned(),
                path,
            };
            async move { inner.run(&job, &demand).await }
        });
        match wait.await {
            Ok(FlightOutcome {
                value: Ok(done),
                coalesced,
            }) => {
                let leader = !coalesced;
                self.record(path, outcome(coalesced, done.rendered), started);
                Ok((done.image, done.stored && leader))
            }
            Ok(FlightOutcome {
                value: Err(error), ..
            }) => {
                self.record(path, Outcome::Error, started);
                Err(error)
            }
            Err(error) => {
                self.record(path, Outcome::Error, started);
                Err(flight_error(error))
            }
        }
    }

    async fn run(&self, job: &Job, demand: &Demand) -> Result<Done, ScheduleError> {
        let budget = FETCH_BUDGET + super::DRAW_BUDGET;
        let work = panicguard::guard("schedule-card-render", self.render_and_store(job, demand));
        match tokio::time::timeout(budget, work).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ScheduleError::Panicked),
            Err(_) => Err(ScheduleError::Timeout),
        }
    }

    async fn render_and_store(&self, job: &Job, demand: &Demand) -> Result<Done, ScheduleError> {
        if let Some(image) = self.cache.get_quiet(&job.key) {
            return Ok(Done {
                image,
                rendered: false,
                stored: false,
            });
        }
        let channel = &job.member.channel_id;
        let start = self.generations.current(channel);
        let at = At {
            channel,
            start,
            path: job.path,
        };
        if job.highlight.is_empty()
            && job.path != Path::Prewarm
            && let Some(image) = self.shared_image(&job.key, &at).await
        {
            return Ok(Done {
                image,
                rendered: false,
                stored: false,
            });
        }
        self.draw_and_store(job, start, demand).await
    }

    pub(in crate::render) async fn shared_image(
        &self,
        key: &ScheduleKey,
        at: &At<'_>,
    ) -> Option<Bytes> {
        let (shared_key, hash) = key.shared();
        let image = self
            .shared
            .open(&self.cache, &shared_key, &hash, at.path)
            .await?;
        if !self.generations.is_stale(at.channel, at.start) {
            self.cache.put(key, &image, at.start);
        }
        Some(image)
    }

    async fn draw_and_store(
        &self,
        job: &Job,
        start: u64,
        demand: &Demand,
    ) -> Result<Done, ScheduleError> {
        let member = &job.member;
        let (photo, cacheable) = if let Some(fetched) = job.prefetched.as_deref() {
            (
                fetched
                    .photos
                    .get(&member.photo)
                    .map(|photo| photo.as_ref().clone()),
                fetched.policy.memory,
            )
        } else {
            let mut fetched = self.member_photo(member, demand).await;
            let photo = fetched
                .photos
                .remove(&member.photo)
                .map(Arc::unwrap_or_clone);
            (photo, fetched.policy.memory)
        };
        let photo_missing = !member.photo.is_empty() && photo.is_none();
        let mut card = card(member, &job.schedule, photo, &job.highlight);
        card.variant = (!job.key.variant.is_empty()).then(|| job.key.variant.clone());
        let png = self
            .draw
            .run("schedule-card-draw", demand, move |draw| draw.draw(&card))
            .await
            .map_err(|offloaded| match offloaded {
                panicguard::Offloaded::Panicked(_) => ScheduleError::Panicked,
                panicguard::Offloaded::Cancelled => ScheduleError::Abandoned,
            })?
            .map_err(draw_error)?;
        if !record::is_card_image(&png) {
            return Err(ScheduleError::MissingPage);
        }
        let image = Bytes::from(png.into_boxed_slice());
        if !job.highlight.is_empty() || !cacheable || photo_missing {
            return Ok(Done {
                image,
                rendered: true,
                stored: false,
            });
        }
        let stored = self.store(job, &image, start).await;
        Ok(Done {
            image,
            rendered: true,
            stored,
        })
    }

    pub(in crate::render) async fn member_photo(
        &self,
        member: &Member,
        demand: &Demand,
    ) -> Fetched {
        let urls = if member.photo.is_empty() {
            &[]
        } else {
            std::slice::from_ref(&member.photo)
        };
        self.photos
            .on(&self.draw.executor, demand, &self.metrics)
            .fetch(urls, false)
            .await
    }

    async fn store(&self, job: &Job, image: &Bytes, start: u64) -> bool {
        if record::encoded_size(image).is_none() {
            return false;
        }
        let (shared_key, hash) = job.key.shared();
        let encoded = self
            .shared
            .enabled()
            .then(|| record::encode(&hash, image))
            .flatten();
        let commit = Commit {
            scope: &job.member.channel_id,
            shared_key: &shared_key,
            generation: start,
            content_version: job.key.content_version(),
        };
        let committed = self
            .generations
            .commit(commit, || async {
                self.cache.put(&job.key, image, start);
                if let Some(encoded) = &encoded {
                    self.shared.write(&shared_key, encoded).await;
                }
            })
            .await;
        if !committed {
            self.metrics.stale_skip(CacheName::Schedule);
        }
        committed
    }
}
