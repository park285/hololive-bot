use std::sync::Arc;

use hololive_render::schedulecard;
use hololive_shared::member::Member;

use super::flight::{Job, JobSchedule};
use super::{Inner, Schedule, ScheduleError, ScheduleKey};
use crate::bot::render::PrewarmError;
use crate::bot::render::draw::{Demand, Priority};
use crate::bot::render::metrics::{CacheName, Lookup, Path, Tier};
use crate::bot::render::shared::Kept;
use crate::scheduleposter::PublishedSchedule;

impl Schedule {
    pub async fn prewarm(
        &self,
        member: &Member,
        schedule: &PublishedSchedule,
    ) -> Result<usize, PrewarmError<ScheduleError>> {
        let missing = self.inner.missing_variants(member, schedule).await;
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
    ) -> Vec<ScheduleKey> {
        let mut variants = schedulecard::variants(&member.channel_id);
        if variants.is_empty() {
            variants.push("");
        }
        let mut missing = Vec::with_capacity(variants.len());
        for variant in variants {
            let key = ScheduleKey::new(member, schedule, variant);
            if !self.is_warm(&key, &member.channel_id).await {
                missing.push(key);
            }
        }
        missing
    }

    async fn is_warm(&self, key: &ScheduleKey, channel: &String) -> bool {
        let (shared_key, hash) = key.shared();
        if self.cache.has(key, Path::Prewarm) {
            let kept = Kept {
                key,
                scope: channel,
                shared_key: &shared_key,
                hash: &hash,
                content_version: key.confirmed_content_version().unwrap_or(0),
            };
            return self.shared.keep(&self.cache, &self.generations, kept).await;
        }
        if !self.shared.enabled() {
            return false;
        }
        let held = self.shared.holds(&shared_key, &hash).await;
        let result = if held { Lookup::Hit } else { Lookup::Miss };
        self.metrics
            .lookup((CacheName::Schedule, Tier::Shared, Path::Prewarm, result));
        held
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
            let commit_version = key.confirmed_content_version().unwrap_or(0);
            let job = Job {
                key,
                member: member.clone(),
                schedule: JobSchedule::Confirmed(schedule.clone()),
                commit_version,
                highlight: Vec::new(),
                prefetched: Some(Arc::clone(&fetched)),
                priority: Priority::Prewarm,
            };
            match self.flight(job).await {
                Ok((_, true)) => warmed += 1,
                Ok((_, false)) => {}
                Err(error) if error.is_budget() => return Ok(warmed),
                Err(source) => return Err(PrewarmError { warmed, source }),
            }
        }
        Ok(warmed)
    }
}
