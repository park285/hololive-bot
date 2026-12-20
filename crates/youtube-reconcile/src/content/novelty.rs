use std::time::SystemTime;

use hololive_model::contracts::sourceobservation::VideoPublicationStatus;
use hololive_youtube_canonical::model::system_time;

use super::{Entity, Session, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Novelty {
    Ineligible,
    Undecided,
    Eligible,
}

fn after(at: SystemTime, baseline: SystemTime) -> Novelty {
    if at > baseline {
        Novelty::Eligible
    } else {
        Novelty::Ineligible
    }
}

fn published(entity: &Entity, baseline: SystemTime) -> Novelty {
    let Some(publication) = &entity.publication else {
        return Novelty::Undecided;
    };
    match publication.status {
        Some(VideoPublicationStatus::Published) => match publication.published_at {
            Some(at) if at.get() <= publication.checked_at.get() => {
                after(system_time(at), baseline)
            }
            _ => Novelty::Undecided,
        },
        Some(VideoPublicationStatus::UpcomingPremiere) => publication
            .scheduled_for
            .map_or(Novelty::Undecided, |at| after(system_time(at), baseline)),
        Some(VideoPublicationStatus::Unresolved) | None => Novelty::Undecided,
    }
}

impl State {
    fn novelty_baseline(&self) -> Option<SystemTime> {
        match (self.earliest_complete_at, self.earliest_baseline_at) {
            (None, baseline) => baseline,
            (Some(complete), Some(baseline)) if baseline <= complete => Some(baseline),
            (Some(complete), _) => Some(complete),
        }
    }

    fn novelty(
        &self,
        baseline: Option<SystemTime>,
        first_positive_at: SystemTime,
        entity: &Entity,
    ) -> Novelty {
        if self.known_elsewhere.contains(&entity.video_id) {
            return Novelty::Ineligible;
        }
        match baseline {
            Some(baseline) if first_positive_at > baseline => published(entity, baseline),
            _ => Novelty::Ineligible,
        }
    }
}

impl Session<'_> {
    pub(super) fn set_earliest_baseline(&mut self) {
        let evidence = self.evidence;
        if evidence.videos.is_empty() && !evidence.complete() {
            return;
        }
        if self
            .state
            .earliest_baseline_at
            .is_none_or(|at| evidence.effective_at < at)
        {
            self.state.earliest_baseline_at = Some(evidence.effective_at);
        }
    }

    fn conflicted(&self, video_id: &str) -> bool {
        self.conflicts
            .iter()
            .any(|conflict| conflict.video_id == video_id)
    }

    pub(super) fn decide_video_novelty(&mut self) {
        let baseline = self.state.novelty_baseline();
        let evidence = self.evidence;
        for entity in &evidence.videos {
            let Some(state) = self.state.videos.get(&entity.video_id) else {
                continue;
            };
            let first_seen = self.applied.contains_key(&entity.video_id);
            if self.conflicted(&entity.video_id) || (!first_seen && !state.novelty_pending) {
                continue;
            }
            let verdict = self
                .state
                .novelty(baseline, state.first_positive_effective_at, entity);
            if let Some(state) = self.state.videos.get_mut(&entity.video_id) {
                state.novelty_pending = verdict == Novelty::Undecided;
            }
            if verdict == Novelty::Eligible {
                self.novel.insert(entity.video_id.clone(), entity.clone());
            }
        }
    }
}
