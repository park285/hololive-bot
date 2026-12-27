use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::Provider;
use hololive_youtube_canonical::model::{LiveStatus, system_time};

use super::{Decision, Evidence, Item, ReduceError, Session, State, item_identity, reduce};
use crate::{Application, EntityKind, MAX_APPLICATIONS, Outcome};

const VIDEO: &str = "vid-a";
const CHANNEL: &str = "UC_TEST";

fn at() -> SystemTime {
    system_time(
        "2026-08-14T09:00:00Z"
            .parse::<hololive_shared::rfc3339::Timestamp>()
            .expect("time"),
    )
}

fn item(external_id: &str, video_id: &str, title: &str) -> Item {
    Item {
        group_key: String::new(),
        provider: Provider::Holodex,
        external_id: external_id.to_owned(),
        video_id: video_id.to_owned(),
        channel_id: if video_id.is_empty() {
            String::new()
        } else {
            CHANNEL.to_owned()
        },
        title: title.to_owned(),
        scheduled_at: at(),
        ended_at: None,
        is_live: false,
        collabo_talent_names: Vec::new(),
        description: String::new(),
    }
}

fn evidence(provider: Provider, items: Vec<Item>) -> Evidence {
    Evidence {
        observation_id: 1,
        provider,
        group_key: "global:hololive-schedule".to_owned(),
        items,
        effective_at: at(),
        received_at: at(),
    }
}

fn session(status: LiveStatus, title: &str) -> State {
    let session = Session {
        video_id: VIDEO.to_owned(),
        channel_id: CHANNEL.to_owned(),
        status,
        title: title.to_owned(),
        scheduled_start_time: Some(at() - Duration::from_hours(1)),
        last_seen_at: at() - Duration::from_hours(1),
        schedule_observed_at: None,
        title_observed_at: None,
    };
    State {
        sessions: [(VIDEO.to_owned(), session)].into(),
    }
}

fn official(state: State, items: Vec<Item>) -> Decision {
    reduce(state, evidence(Provider::HololiveOfficial, items)).expect("reduce")
}

#[test]
fn a_youtube_video_id_creates_an_upcoming_session_even_when_the_item_is_live() {
    let live = Item {
        is_live: true,
        ..item("ext-1", VIDEO, "Official")
    };
    let decision = official(State::default(), vec![live]);
    assert_eq!(decision.sessions.len(), 1);
    let created = &decision.sessions[0];
    assert_eq!(
        (created.video_id.as_str(), created.status),
        (VIDEO, LiveStatus::Upcoming)
    );
    assert_eq!(
        (created.scheduled_start_time, created.title_observed_at),
        (Some(at()), Some(at()))
    );
    assert_eq!(decision.items[0].provider, Provider::HololiveOfficial);
    assert_eq!(decision.items[0].group_key, "global:hololive-schedule");
    assert_eq!(
        decision.applications,
        [
            Application::new(EntityKind::ScheduleItem, "yt:vid-a", Outcome::Applied),
            Application::new(EntityKind::LiveSession, VIDEO, Outcome::ScheduleMerged),
        ]
    );
}

#[test]
fn repeated_items_for_one_video_emit_one_final_session() {
    let decision = official(
        State::default(),
        vec![item("untitled", VIDEO, ""), item("titled", VIDEO, "Titled")],
    );
    assert_eq!(decision.sessions.len(), 1);
    assert_eq!(decision.sessions[0].title, "Titled");
    assert_eq!(decision.sessions[0].title_observed_at, Some(at()));
    assert_eq!(decision.items.len(), 2);
}

#[test]
fn collaboration_names_are_kept_on_the_item() {
    let collab = Item {
        collabo_talent_names: vec!["Guest One".to_owned()],
        ..item(VIDEO, VIDEO, "Collab")
    };
    let decision = official(State::default(), vec![collab]);
    assert_eq!(decision.items[0].collabo_talent_names, ["Guest One"]);
}

#[test]
fn a_live_flag_never_flips_an_upcoming_session_to_live() {
    let live = Item {
        is_live: true,
        ..item(VIDEO, VIDEO, "Now")
    };
    let decision = official(session(LiveStatus::Upcoming, "Soon"), vec![live]);
    assert_eq!(decision.sessions.len(), 1);
    assert_eq!(decision.sessions[0].status, LiveStatus::Upcoming);
    assert_eq!(decision.sessions[0].title, "Now");
}

#[test]
fn temporary_identities_never_merge_into_a_session() {
    let temporary = item("holodex-temp", "", "Temp");
    let decision = reduce(
        session(LiveStatus::Upcoming, "Keep"),
        evidence(Provider::Holodex, vec![temporary]),
    )
    .expect("reduce");
    assert_eq!(decision.sessions, []);
    assert_eq!(decision.items.len(), 1);
    assert_eq!(
        item_identity(Provider::Holodex, &decision.items[0]),
        "tmp:holodex:holodex-temp"
    );
}

#[test]
fn ended_sessions_are_not_reactivated() {
    let again = Item {
        is_live: true,
        ..item(VIDEO, VIDEO, "Again")
    };
    let decision = official(session(LiveStatus::Ended, "Old"), vec![again]);
    assert_eq!(decision.sessions, []);
    assert_eq!(decision.applications.len(), 1);
}

#[test]
fn an_item_without_a_channel_does_not_create_a_session() {
    let orphan = Item {
        channel_id: String::new(),
        ..item(VIDEO, VIDEO, "Orphan")
    };
    assert_eq!(official(State::default(), vec![orphan]).sessions, []);
}

#[test]
fn an_empty_group_key_is_rejected() {
    let mut keyless = evidence(Provider::Holodex, Vec::new());
    keyless.group_key = String::new();
    assert_eq!(
        reduce(State::default(), keyless),
        Err(ReduceError::EmptyGroupKey)
    );
}

#[test]
fn applications_are_bounded() {
    let items = (0..=MAX_APPLICATIONS)
        .map(|index| item(&index.to_string(), "", ""))
        .collect();
    let decision = reduce(State::default(), evidence(Provider::Holodex, items)).expect("reduce");
    assert_eq!(decision.items.len(), MAX_APPLICATIONS + 1);
    assert_eq!(decision.applications.len(), MAX_APPLICATIONS);
}
