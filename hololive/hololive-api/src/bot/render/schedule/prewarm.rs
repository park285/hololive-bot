use std::sync::Arc;

use hololive_render::schedulecard::{self, Template};
use hololive_shared::member::Member;

use super::flight::{At, Job};
use super::{Design, Inner, Schedule, ScheduleError, ScheduleKey};
use crate::bot::render::PrewarmError;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::metrics::Path;
use crate::bot::render::shared::Kept;
use crate::scheduleposter::PublishedSchedule;

impl Schedule {
    pub async fn prewarm(
        &self,
        member: &Member,
        schedule: &PublishedSchedule,
        template: Template,
    ) -> Result<usize, PrewarmError<ScheduleError>> {
        let missing = self
            .inner
            .missing_variants(member, schedule, template)
            .await;
        if missing.is_empty() {
            return Ok(0);
        }
        self.inner.prewarm_variants(member, schedule, missing).await
    }
}

impl Inner {
    async fn missing_variants(
        &self,
        member: &Member,
        schedule: &PublishedSchedule,
        template: Template,
    ) -> Vec<ScheduleKey> {
        let mut variants = schedulecard::variants(&member.channel_id, self.format, template);
        if variants.is_empty() {
            variants.push("");
        }
        let mut missing = Vec::with_capacity(variants.len());
        for variant in variants {
            let key = ScheduleKey::new(
                member,
                schedule,
                &Design {
                    format: self.format,
                    template,
                    variant,
                },
            );
            if !self.is_warm(&key, &member.channel_id).await {
                missing.push(key);
            }
        }
        missing
    }

    async fn is_warm(&self, key: &ScheduleKey, channel: &String) -> bool {
        if self.cache.has(key, Path::Prewarm) {
            let (shared_key, hash) = key.shared();
            let kept = Kept {
                key,
                scope: channel,
                shared_key: &shared_key,
                hash: &hash,
                content_version: key.content_version(),
            };
            return self.shared.keep(&self.cache, &self.generations, kept).await;
        }
        let at = At {
            channel,
            start: self.generations.current(channel),
            path: Path::Prewarm,
        };
        self.shared_pages(key, &at).await.is_some()
    }

    async fn prewarm_variants(
        self: &Arc<Self>,
        member: &Member,
        schedule: &PublishedSchedule,
        missing: Vec<ScheduleKey>,
    ) -> Result<usize, PrewarmError<ScheduleError>> {
        let demand = Demand::new(Priority::Prewarm);
        let fetched = Arc::new(self.member_photo(member, &demand).await);
        let photo_missing = !member.photo.is_empty() && !fetched.photos.contains_key(&member.photo);
        if !fetched.policy.memory || photo_missing {
            return Ok(0);
        }
        let mut warmed = 0;
        for key in missing {
            let job = Job {
                key,
                member: member.clone(),
                schedule: schedule.clone(),
                highlight: Vec::new(),
                prefetched: Some(Arc::clone(&fetched)),
                priority: Priority::Prewarm,
            };
            match self.flight(job, None).await {
                Ok((_, true)) => warmed += 1,
                Ok((_, false)) => {}
                Err(error) if error.is_budget() => return Ok(warmed),
                Err(source) => return Err(PrewarmError { warmed, source }),
            }
        }
        Ok(warmed)
    }
}
