use std::future::Future;
use std::sync::Arc;

use hololive_api_shared::scheduleposter::{self, CardRequest, PublishedSchedule};
use hololive_bot_commands::handlers::{CelebrationFinder, MemberLookup, SchedulePosterReader};
use hololive_bot_commands::render::Sources;
use hololive_bot_commands::render::calendar::CalendarMonth;
use hololive_shared::member::{self, CalendarEntry, Member};
use time::Date;

use super::cached_calendar::{CachedCelebrationFinder, CalendarCacheStore};

pub trait CelebrationRefresher: CelebrationFinder {
    fn refresh_celebrations_in_month(
        &self,
        month: u8,
        reference_year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send;
}

impl<F, C> CelebrationRefresher for CachedCelebrationFinder<F, C>
where
    F: CelebrationFinder + 'static,
    C: CalendarCacheStore + 'static,
{
    fn refresh_celebrations_in_month(
        &self,
        month: u8,
        reference_year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        Self::refresh_celebrations_in_month(self, month, reference_year)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PrerenderSourceError {
    #[error("load calendar entries or members: {0}")]
    Member(#[from] member::Error),
    #[error("load published schedule card: {0}")]
    SchedulePoster(#[from] scheduleposter::Error),
}

pub struct BotPrerenderSources<CF, L, P> {
    calendar: Arc<CF>,
    lookup: Arc<L>,
    posters: Arc<P>,
}

impl<CF, L, P> BotPrerenderSources<CF, L, P> {
    pub const fn new(calendar: Arc<CF>, lookup: Arc<L>, posters: Arc<P>) -> Self {
        Self {
            calendar,
            lookup,
            posters,
        }
    }
}

impl<CF, L, P> Sources for BotPrerenderSources<CF, L, P>
where
    CF: CelebrationRefresher + 'static,
    L: MemberLookup + 'static,
    P: SchedulePosterReader + 'static,
{
    type Error = PrerenderSourceError;

    async fn calendar_entries(
        &self,
        month: CalendarMonth,
    ) -> Result<Vec<CalendarEntry>, Self::Error> {
        self.calendar
            .refresh_celebrations_in_month(month.month, month.year)
            .await
            .map_err(PrerenderSourceError::Member)
    }

    async fn members(&self) -> Result<Vec<Member>, Self::Error> {
        let roster = self.lookup.roster().await?;
        Ok(roster.members().to_vec())
    }

    async fn published_card(
        &self,
        member: &Member,
        day: Date,
    ) -> Result<Option<PublishedSchedule>, Self::Error> {
        let request = CardRequest {
            channel_id: member.channel_id.clone(),
            on: day,
        };
        self.posters
            .published_member_rows(&request)
            .await
            .map_err(PrerenderSourceError::SchedulePoster)
    }
}
