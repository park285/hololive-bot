use hololive_api_shared::scheduleposter::xtimeline::Post;
use time::{Duration, OffsetDateTime};

use super::Shared;
use crate::config::Target;
use crate::metrics::TimelineTask;
use crate::source::SourceError;

const STALE_AFTER: Duration = Duration::minutes(30);
pub const NOT_COLLECTED: &str = "x timeline not collected";
pub const STALE: &str = "x timeline stale";
pub const NOT_COVERED: &str = "x timeline window not covered";

pub struct Timeline {
    pub posts: Vec<Post>,
    pub gap: Option<SourceError>,
}

impl Timeline {
    const fn missing(gap: SourceError) -> Self {
        Self {
            posts: Vec::new(),
            gap: Some(gap),
        }
    }
}

impl Shared {
    pub(crate) async fn timeline(
        &self,
        task: TimelineTask,
        target: &Target,
        since: OffsetDateTime,
    ) -> Timeline {
        let timeline = self.collected_timeline(target, since).await;
        self.metrics
            .timeline(task, &target.channel_id, timeline.gap.is_none());
        timeline
    }

    async fn collected_timeline(&self, target: &Target, since: OffsetDateTime) -> Timeline {
        let collected = match self.store.x_timeline(&target.x_user_id, since).await {
            Ok(Some(collected)) => collected,
            Ok(None) => return Timeline::missing(SourceError::Incomplete(NOT_COLLECTED)),
            Err(error) => return Timeline::missing(SourceError::Timeline(error)),
        };
        let gap = if self.now() - collected.collected_at > STALE_AFTER {
            Some(SourceError::Incomplete(STALE))
        } else if collected.covered_from > since {
            Some(SourceError::Incomplete(NOT_COVERED))
        } else {
            None
        };
        Timeline {
            posts: collected.posts,
            gap,
        }
    }
}
