use std::sync::Arc;

use hololive_api_shared::scheduleposter::PublishedSchedule;
use hololive_store::member::Member;

use super::{Inner, Schedule, ScheduleError, ScheduleKey};
use crate::render::PrewarmError;
use crate::render::draw::{Demand, Priority};
use crate::render::photos::CachePolicy;

impl Schedule {
    pub async fn prewarm(
        &self,
        member: &Member,
        schedule: &PublishedSchedule,
    ) -> Result<usize, PrewarmError<ScheduleError>> {
        let missing = self.inner.missing_variants(member, schedule);
        if missing.is_empty() {
            return Ok(0);
        }
        self.inner.prewarm_variants(member, schedule, missing).await
    }
}

impl Inner {
    fn missing_variants(&self, member: &Member, schedule: &PublishedSchedule) -> Vec<ScheduleKey> {
        let mut variants = hololive_render_schedule::variants(&member.channel_id);
        if variants.is_empty() {
            variants.push("");
        }
        variants
            .into_iter()
            .map(|variant| ScheduleKey::new(member, schedule, variant))
            .filter(|key| !self.cache.is_warm(key))
            .collect()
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
        if fetched.policy == CachePolicy::Uncacheable || photo_missing {
            return Err(PrewarmError {
                warmed: 0,
                source: ScheduleError::MissingPhoto,
            });
        }
        let mut warmed = 0;
        let mut kept = true;
        for key in missing {
            match self
                .flight(
                    key.clone(),
                    member,
                    schedule,
                    Vec::new(),
                    Some(&fetched),
                    Priority::Prewarm,
                )
                .await
            {
                Ok((_, stored)) => {
                    warmed += usize::from(stored);
                    kept &= self.cache.get_quiet(&key).is_some();
                }
                Err(error) if error.is_budget() => return Ok(warmed),
                Err(source) => return Err(PrewarmError { warmed, source }),
            }
        }
        if kept {
            Ok(warmed)
        } else {
            Err(PrewarmError {
                warmed,
                source: ScheduleError::NotKept,
            })
        }
    }
}
