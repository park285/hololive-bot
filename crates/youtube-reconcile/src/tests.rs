use super::{EntityKind, Outcome};

#[test]
fn entity_kinds_keep_their_persisted_labels() {
    let labels = [
        (EntityKind::ScheduleItem, "youtube_schedule_item"),
        (EntityKind::LiveSession, "youtube_live_session"),
        (EntityKind::ChannelProfile, "youtube_channel_profile"),
        (EntityKind::ChannelPhoto, "youtube_channel_photo"),
        (EntityKind::Video, "youtube_video"),
        (EntityKind::ContentChannelHead, "content_channel_head"),
    ];
    for (kind, label) in labels {
        assert_eq!(kind.label(), label);
    }
}

#[test]
fn outcomes_keep_their_persisted_labels() {
    let labels = [
        (Outcome::Applied, "APPLIED"),
        (Outcome::ScheduleMerged, "SCHEDULE_MERGED"),
        (Outcome::OlderRetained, "OLDER_RETAINED"),
        (Outcome::Conflict, "CONFLICT"),
        (Outcome::InvalidRetained, "INVALID_RETAINED"),
        (Outcome::ClearPending, "CLEAR_PENDING"),
        (Outcome::ClearDisabled, "CLEAR_DISABLED"),
        (Outcome::Cleared, "CLEARED"),
        (Outcome::CanonicalUnchanged, "CANONICAL_UNCHANGED"),
        (Outcome::ChangePending, "CHANGE_PENDING"),
        (Outcome::ChangeDisabled, "CHANGE_DISABLED"),
        (Outcome::OlderPositiveRetained, "OLDER_POSITIVE_RETAINED"),
        (Outcome::ConflictKeep, "CONFLICT_KEEP"),
        (Outcome::Replay, "REPLAY"),
        (Outcome::Ended, "ENDED"),
        (Outcome::EndCandidate, "END_CANDIDATE"),
        (Outcome::EndCandidateCleared, "END_CANDIDATE_CLEARED"),
        (Outcome::KeepEnded, "KEEP_ENDED"),
        (Outcome::LiveStartUnconfirmed, "LIVE_START_UNCONFIRMED"),
        (
            Outcome::LiveWithoutPositiveRetained,
            "LIVE_WITHOUT_POSITIVE_RETAINED",
        ),
        (Outcome::NewerPositiveRetained, "NEWER_POSITIVE_RETAINED"),
        (Outcome::UnresolvableIgnored, "UNRESOLVABLE_IGNORED"),
        (Outcome::UnresolvableRetained, "UNRESOLVABLE_RETAINED"),
        (Outcome::UnresolvableTracked, "UNRESOLVABLE_TRACKED"),
    ];
    for (outcome, label) in labels {
        assert_eq!(outcome.into_str(), label);
    }
}
