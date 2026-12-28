use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};

use hololive_api_shared::scheduleposter::Candidate;
use hololive_shared::failure::Failure;
use time::{Duration, OffsetDateTime};

use super::{LOOKBACK, MAX_TIMELINE_PAGES, PageEnd, Shared, Target, ago, take_page};
use crate::metrics::{TimelineEvent, TimelineTask};
use crate::source::StatusPage;

const RECHECK_AFTER: Duration = Duration::hours(6);
const MAX_SNAPSHOT_BYTES: usize = 128 << 10;

#[derive(Default)]
pub struct CandidateHistory {
    completed: HashMap<String, Snapshot>,
    hash: RandomState,
}

struct Snapshot {
    first: Option<Vec<u64>>,
    checked: OffsetDateTime,
    candidates: Vec<Candidate>,
}

impl Snapshot {
    fn starts_like(&self, other: &Self) -> bool {
        let (Some(ours), Some(theirs)) = (&self.first, &other.first) else {
            return false;
        };
        let common = ours.len().min(theirs.len());
        ours[..common] == theirs[..common]
    }

    fn fits(&self) -> bool {
        let mut bytes = self.candidates.capacity() * size_of::<Candidate>();
        for candidate in &self.candidates {
            bytes += candidate.channel_id.capacity()
                + candidate.x_user_id.capacity()
                + candidate.image_url.capacity()
                + candidate.post_url.capacity()
                + candidate.text_excerpt.capacity();
        }
        bytes <= MAX_SNAPSHOT_BYTES
    }
}

fn head(hash: &RandomState, page: &StatusPage) -> Vec<u64> {
    let hashed = page.results.iter().map(|item| {
        hash.hash_one((
            &item.id,
            &item.text,
            item.created_timestamp,
            &item.author.id,
            item.reposted(),
            item.original(),
            item.first_photo(),
        ))
    });
    hashed.collect()
}

impl CandidateHistory {
    pub(super) async fn collect(
        &mut self,
        shared: &Shared,
        now: OffsetDateTime,
        auto_review: bool,
    ) -> Vec<Failure> {
        let mut errors = Vec::new();
        for target in shared
            .config
            .targets
            .iter()
            .filter(|t| !t.x_user_id.is_empty())
        {
            let (end, snapshot) = self.scan(shared, target, now).await;
            let complete = matches!(end, PageEnd::Completed);
            if let Some(error) = end.into_error() {
                errors.push(Failure::wrap(
                    format!("collect target {}", target.x_user_id),
                    error,
                ));
            }
            match shared
                .store
                .insert_candidates(&snapshot.candidates, auto_review)
                .await
            {
                Ok(inserted) => {
                    if inserted > 0 {
                        tracing::info!(
                            channel_id = target.channel_id,
                            inserted,
                            "Schedule poster candidates found"
                        );
                    }
                    if complete && snapshot.first.is_some() && snapshot.fits() {
                        self.completed.insert(target.x_user_id.clone(), snapshot);
                    }
                }
                Err(e) => errors.push(Failure::wrap("insert schedule poster candidates", e)),
            }
        }
        errors
    }

    async fn scan(
        &mut self,
        shared: &Shared,
        target: &Target,
        now: OffsetDateTime,
    ) -> (PageEnd, Snapshot) {
        let cutoff = ago(now, LOOKBACK);
        let mut previous = self
            .completed
            .remove(&target.x_user_id)
            .filter(|old| (Duration::ZERO..RECHECK_AFTER).contains(&(now - old.checked)));
        let mut snapshot = Snapshot {
            first: None,
            checked: now,
            candidates: Vec::new(),
        };
        let mut first = true;
        let end = shared
            .collect_pages(TimelineTask::Collect, target, MAX_TIMELINE_PAGES, |page| {
                if first {
                    first = false;
                    if !page.cursor.bottom.is_empty() {
                        snapshot.first = Some(head(&self.hash, page));
                    }
                    if let Some(mut old) = previous.take().filter(|old| old.starts_like(&snapshot))
                    {
                        old.candidates.retain(|c| c.posted_at >= cutoff);
                        snapshot = old;
                        shared
                            .metrics
                            .timeline_event(TimelineTask::Collect, TimelineEvent::Unchanged);
                        return true;
                    }
                }
                take_page(page, target, cutoff, &mut snapshot.candidates)
            })
            .await;
        (end, snapshot)
    }
}
