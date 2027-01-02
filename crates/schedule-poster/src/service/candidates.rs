use hololive_api_shared::scheduleposter::Candidate;
use hololive_api_shared::scheduleposter::xtimeline::Post;
use hololive_shared::failure::Failure;
use time::OffsetDateTime;

use super::{EXCERPT_RUNES, LOOKBACK, POSTER_TEXT, Shared, ago};
use crate::config::Target;
use crate::metrics::TimelineTask;
use crate::source::{IMAGE_HOST, https_host};

impl Shared {
    pub(super) async fn collect_candidates(
        &self,
        now: OffsetDateTime,
        auto_review: bool,
    ) -> Vec<Failure> {
        let cutoff = ago(now, LOOKBACK);
        let mut errors = Vec::new();
        for target in self
            .config
            .targets
            .iter()
            .filter(|t| !t.x_user_id.is_empty())
        {
            let timeline = self.timeline(TimelineTask::Collect, target, cutoff).await;
            if let Some(gap) = timeline.gap {
                errors.push(Failure::wrap(
                    format!("collect target {}", target.x_user_id),
                    gap,
                ));
            }
            let candidates: Vec<Candidate> = timeline
                .posts
                .iter()
                .filter_map(|post| candidate_from(post, target))
                .collect();
            match self.store.insert_candidates(&candidates, auto_review).await {
                Ok(0) => {}
                Ok(inserted) => tracing::info!(
                    channel_id = target.channel_id,
                    inserted,
                    "Schedule poster candidates found"
                ),
                Err(e) => errors.push(Failure::wrap("insert schedule poster candidates", e)),
            }
        }
        errors
    }
}

pub(super) fn candidate_from(post: &Post, target: &Target) -> Option<Candidate> {
    if post.reply || !POSTER_TEXT.is_match(&post.text) {
        return None;
    }
    let photo = post.photos.first()?;
    if https_host(photo).as_deref() != Some(IMAGE_HOST) {
        tracing::warn!(
            post_id = post.id,
            image_url = photo,
            "Schedule poster photo skipped: unexpected image URL"
        );
        return None;
    }
    let id = post.id.parse::<i64>().ok().filter(|id| *id > 0)?;
    Some(Candidate {
        id,
        channel_id: target.channel_id.clone(),
        x_user_id: target.x_user_id.clone(),
        post_url: format!("https://x.com/i/status/{}", post.id),
        image_url: photo.clone(),
        text_excerpt: post.text.chars().take(EXCERPT_RUNES).collect(),
        posted_at: post.posted_at.get(),
    })
}
