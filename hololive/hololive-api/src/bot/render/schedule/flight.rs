use std::sync::Arc;

use bytes::Bytes;
use cache::flight::{FlightError, FlightOptions, FlightOutcome, SingleFlight};
use hololive_render::schedulecard::{self, Template};
use hololive_shared::member::Member;
use hololive_shared::panicguard;
use tokio::time::Instant;

use super::{CardInput, Inner, ScheduleError, ScheduleKey, card, validate_album};
use crate::bot::render::cache::Album;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::generation::Commit;
use crate::bot::render::metrics::{CacheName, Lookup, Outcome, Path, Tier};
use crate::bot::render::photos::{FETCH_BUDGET, Fetched};
use crate::bot::render::record;
use crate::scheduleposter::PublishedSchedule;

#[derive(Clone, Debug)]
pub(in crate::bot::render) struct Done {
    pages: Album,
    rendered: bool,
    stored: bool,
}

pub(super) type Flights = SingleFlight<String, Result<Done, ScheduleError>>;

#[derive(Clone)]
pub(in crate::bot::render) struct Job {
    pub(in crate::bot::render) key: ScheduleKey,
    pub(in crate::bot::render) member: Member,
    pub(in crate::bot::render) schedule: PublishedSchedule,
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
        FlightError::TimedOut => ScheduleError::Budget,
        FlightError::Panicked => ScheduleError::Panicked,
        FlightError::Abandoned => ScheduleError::Abandoned,
    }
}

fn flight_options(template: Template, deadline: Option<Instant>) -> FlightOptions {
    let options = FlightOptions::detach();
    if template == Template::Orbit
        && let Some(deadline) = deadline
    {
        let now = Instant::now();
        let until = now + deadline.saturating_duration_since(now) * 3 / 4;
        return options.with_deadline(until);
    }
    options
}

impl Inner {
    fn record(&self, path: Path, outcome: Outcome, started: Instant) {
        self.metrics
            .duration((CacheName::Schedule, path, outcome), started.elapsed());
    }

    pub(in crate::bot::render) async fn flight(
        self: &Arc<Self>,
        job: Job,
        deadline: Option<Instant>,
    ) -> Result<(Album, bool), ScheduleError> {
        let (started, path, prewarm) = (
            Instant::now(),
            job.path(),
            job.priority == Priority::Prewarm,
        );
        let cached = if prewarm {
            self.cache.has_quiet(&job.key).then(Vec::new)
        } else {
            self.cache.get(&job.key, Path::Request)
        };
        if let Some(pages) = cached {
            self.record(path, Outcome::Hit, started);
            return Ok((pages, false));
        }
        let options = flight_options(job.key.template, deadline);
        let text = job.key.text();
        let demand = self.draw.demand(&text, job.priority);
        let inner = Arc::clone(self);
        let waited = self
            .flights
            .run(text, options, move || async move {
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
                let pages = if prewarm { Vec::new() } else { done.pages };
                Ok((pages, done.stored && leader))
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
        let orbit = job.key.template == Template::Orbit;
        let budget = if orbit {
            super::DRAW_BUDGET
        } else {
            FETCH_BUDGET + super::DRAW_BUDGET
        };
        let work = panicguard::guard("schedule-card-render", self.render_and_store(job, demand));
        match tokio::time::timeout(budget, work).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ScheduleError::Panicked),
            Err(_) if orbit => Err(ScheduleError::Budget),
            Err(_) => Err(ScheduleError::Timeout),
        }
    }

    async fn render_and_store(&self, job: &Job, demand: &Demand) -> Result<Done, ScheduleError> {
        if let Some(pages) = self.cache.get_quiet(&job.key) {
            return Ok(Done {
                pages,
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
            && let Some(pages) = self.shared_pages(&job.key, &at).await
        {
            return Ok(Done {
                pages,
                rendered: false,
                stored: false,
            });
        }
        self.draw_and_store(job, start, demand).await
    }

    pub(in crate::bot::render) async fn shared_pages(
        &self,
        key: &ScheduleKey,
        at: &At<'_>,
    ) -> Option<Album> {
        if !self.shared.enabled() {
            return None;
        }
        let (shared_key, hash) = key.shared();
        let pages = self
            .shared
            .read(&shared_key)
            .await
            .and_then(|r| record::open(r, &hash));
        let result = if pages.is_some() {
            Lookup::Hit
        } else {
            Lookup::Miss
        };
        self.metrics
            .lookup((CacheName::Schedule, Tier::Shared, at.path, result));
        let pages = pages?;
        if !self.generations.is_stale(at.channel, at.start) {
            self.cache.put(key, &pages, at.start);
        }
        Some(pages)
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
        let input = CardInput {
            member,
            schedule: &job.schedule,
            photo: photo.as_deref(),
            highlight: &job.highlight,
        };
        let mut card = card(&input);
        card.variant = Some(job.key.variant.clone()).filter(|v| !v.is_empty());
        let template = job.key.template;
        if template == Template::Orbit && card.items.len() > schedulecard::MAX_ITEMS {
            return Err(ScheduleError::Budget);
        }
        let format = self.format;
        let pages: Album = self
            .draw
            .run("schedule-card-draw", demand, move |draw| {
                draw.draw(&card, format, template)
            })
            .await
            .map_err(|offloaded| match offloaded {
                panicguard::Offloaded::Panicked(_) => ScheduleError::Panicked,
                panicguard::Offloaded::Cancelled => ScheduleError::Abandoned,
            })?
            .map_err(draw_error)?
            .into_iter()
            .map(Bytes::from)
            .collect();
        validate_album(&pages)?;
        let photo_missing = !member.photo.is_empty() && photo.is_none();
        if !job.highlight.is_empty() || !fetched.policy.memory || photo_missing {
            return Ok(Done {
                pages,
                rendered: true,
                stored: false,
            });
        }
        let stored = self.store(job, &pages, start).await;
        Ok(Done {
            pages,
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
            .on(&self.draw.executor, demand)
            .fetch(&urls, false)
            .await
    }

    async fn store(&self, job: &Job, pages: &[Bytes], start: u64) -> bool {
        if record::encoded_size(pages).is_none() {
            return false;
        }
        let (shared_key, hash) = job.key.shared();
        let encoded = self
            .shared
            .enabled()
            .then(|| record::encode(&hash, pages))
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
                self.cache.put(&job.key, pages, start);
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
