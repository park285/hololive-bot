use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOptions, FlightOutcome, SingleFlight};
use hololive_render::schedulecard;
use hololive_shared::member::Member;
use hololive_shared::panicguard;
use tokio::time::Instant;

use super::{
    CardInput, CollectedCardInput, Inner, ScheduleError, ScheduleKey, card, collected_card,
};
use crate::bot::collectedschedule::CollectedSchedule;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::generation::Commit;
use crate::bot::render::metrics::{CacheName, Lookup, Outcome, Path, Tier};
use crate::bot::render::photos::{FETCH_BUDGET, Fetched};
use crate::bot::render::record;
use crate::scheduleposter::PublishedSchedule;

#[derive(Clone, Debug)]
pub(in crate::bot::render) struct Done {
    image: Bytes,
    rendered: bool,
    stored: bool,
}

pub(super) type Flights = SingleFlight<String, Result<Done, ScheduleError>>;

#[derive(Clone)]
pub(in crate::bot::render) enum JobSchedule {
    Confirmed(PublishedSchedule),
    Collected(CollectedSchedule),
}

#[derive(Clone)]
pub(in crate::bot::render) struct Job {
    pub(in crate::bot::render) key: ScheduleKey,
    pub(in crate::bot::render) member: Member,
    pub(in crate::bot::render) schedule: JobSchedule,
    pub(in crate::bot::render) commit_version: i64,
    pub(in crate::bot::render) highlight: Vec<i64>,
    pub(in crate::bot::render) prefetched: Option<Arc<Fetched>>,
    pub(in crate::bot::render) priority: Priority,
}

impl Job {
    const fn path(&self) -> Path {
        if matches!(self.priority, Priority::Prewarm) {
            Path::Prewarm
        } else {
            Path::Request
        }
    }
}

pub(in crate::bot::render) struct At<'a> {
    pub(in crate::bot::render) channel: &'a String,
    pub(in crate::bot::render) start: u64,
    pub(in crate::bot::render) path: Path,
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

fn draw_error(error: schedulecard::RenderError) -> ScheduleError {
    match error {
        schedulecard::RenderError::Budget => ScheduleError::Budget,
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

    pub(in crate::bot::render) async fn flight(
        self: &Arc<Self>,
        job: Job,
    ) -> Result<(Bytes, bool), ScheduleError> {
        let (started, path, prewarm) = (
            Instant::now(),
            job.path(),
            job.priority == Priority::Prewarm,
        );
        let cached = if prewarm {
            self.cache.get_quiet(&job.key)
        } else {
            self.cache.get(&job.key, Path::Request)
        };
        if let Some(image) = cached {
            self.record(path, Outcome::Hit, started);
            return Ok((image, false));
        }
        let text = job.key.text();
        let demand = self.draw.demand(&text, job.priority);
        let inner = Arc::clone(self);
        let waited = self
            .flights
            .run(text, FlightOptions::detach(), move || async move {
                inner.run(&job, &demand).await
            })
            .await;
        match waited {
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
            path: job.path(),
        };
        if job.highlight.is_empty()
            && job.priority != Priority::Prewarm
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

    pub(in crate::bot::render) async fn shared_image(
        &self,
        key: &ScheduleKey,
        at: &At<'_>,
    ) -> Option<Bytes> {
        let shared = self.shared_cache(key);
        if !shared.enabled() {
            return None;
        }
        let (shared_key, hash) = key.shared();
        let image = shared
            .read(&shared_key)
            .await
            .and_then(|r| record::open(r, &hash));
        let result = if image.is_some() {
            Lookup::Hit
        } else {
            Lookup::Miss
        };
        self.metrics
            .lookup((CacheName::Schedule, Tier::Shared, at.path, result));
        let image = image?;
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
        let fetched = match &job.prefetched {
            Some(fetched) => Arc::clone(fetched),
            None => Arc::new(self.member_photo(member, demand).await),
        };
        let photo = fetched.photos.get(&member.photo).cloned();
        let mut card = match &job.schedule {
            JobSchedule::Confirmed(schedule) => card(&CardInput {
                member,
                schedule,
                photo: photo.as_deref(),
                highlight: &job.highlight,
            }),
            JobSchedule::Collected(schedule) => collected_card(&CollectedCardInput {
                member,
                schedule,
                photo: photo.as_deref(),
            }),
        };
        card.variant = Some(job.key.variant().to_owned()).filter(|v| !v.is_empty());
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
        let photo_missing = !member.photo.is_empty() && photo.is_none();
        if !job.highlight.is_empty() || !fetched.policy.memory || photo_missing {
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

    pub(in crate::bot::render) async fn member_photo(
        &self,
        member: &Member,
        demand: &Demand,
    ) -> Fetched {
        let urls: Vec<String> = std::iter::once(&member.photo)
            .filter(|p| !p.is_empty())
            .cloned()
            .collect();
        self.photos
            .on(&self.draw.executor, demand, &self.metrics)
            .fetch(&urls, false)
            .await
    }

    async fn store(&self, job: &Job, image: &Bytes, start: u64) -> bool {
        if record::encoded_size(image).is_none() {
            return false;
        }
        let shared = self.shared_cache(&job.key);
        let (shared_key, hash) = job.key.shared();
        let encoded = shared
            .enabled()
            .then(|| record::encode(&hash, image))
            .flatten();
        let commit = Commit {
            scope: &job.member.channel_id,
            shared_key: &shared_key,
            generation: start,
            content_version: job.commit_version,
        };
        let committed = self
            .generations
            .commit(commit, || async {
                self.cache.put(&job.key, image, start);
                if let Some(encoded) = &encoded {
                    shared.write(&shared_key, encoded).await;
                }
            })
            .await;
        if !committed {
            self.metrics.stale_skip(CacheName::Schedule);
        }
        committed
    }
}
