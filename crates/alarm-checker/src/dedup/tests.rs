use std::sync::Arc;

use hololive_alarm_core::keys::{self, Category};
use hololive_alarm_core::kv::Kv;
use time::{Duration, OffsetDateTime};

use super::{Dedup, Outstanding, Subject, format_scheduled};
use crate::testing::{TestKv, at};

const GO_UPCOMING_MARKER: &str = r#"{"notified_at":"2026-04-14T03:00:07Z"}"#;
const GO_LOGICAL_MARKER: &str = r#"{"stream_id":"vid-1","start_scheduled":"2026-04-14T03:05:00Z","notified_at":"2026-04-14T03:00:07Z"}"#;
const ROOM: &str = "room-1";
const OWNER: &str = "delivery-1";

fn now() -> OffsetDateTime {
    at("2026-04-14T03:00:07.123456789Z")
}

fn start() -> OffsetDateTime {
    at("2026-04-14T12:05:42.5+09:00")
}

fn subject() -> Subject<'static> {
    Subject {
        channel_id: "UCchannel",
        stream_id: "vid-1",
        title: "title vid-1",
    }
}

fn rooms(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn dedup() -> (Arc<TestKv>, Dedup<TestKv>) {
    let kv = Arc::new(TestKv::default());
    (Arc::clone(&kv), Dedup::new(kv))
}

#[tokio::test]
async fn upcoming_markers_match_go_bytes() {
    let (kv, dedup) = dedup();
    let event = subject().event(ROOM);
    dedup
        .mark_upcoming(event, start(), now())
        .await
        .expect("mark");
    assert_eq!(
        kv.value(&event.upcoming(start())).as_deref(),
        Some(GO_UPCOMING_MARKER)
    );
    assert_eq!(
        kv.value(&event.schedule_index()).as_deref(),
        Some(GO_LOGICAL_MARKER)
    );
    assert_eq!(format_scheduled(start()), "2026-04-14T03:05:00Z");
}

#[tokio::test(flavor = "current_thread")]
async fn racing_checkers_claim_a_pair_once() {
    let kv = Arc::new(TestKv::default());
    let first = Dedup::new(Arc::clone(&kv));
    let second = Dedup::new(Arc::clone(&kv));
    let notify = keys::claim(ROOM, "vid-1", Some(start()), Category::Target);
    let logical = subject().event(ROOM).claim(Some(start()), Category::Target);
    let outstanding = [Outstanding::default(), Outstanding::default()];
    let (left, right) = tokio::join!(
        first.claim_pair(&notify, &logical, OWNER, &outstanding[0]),
        second.claim_pair(&notify, &logical, OWNER, &outstanding[1])
    );
    let mut outcomes = [left.expect("left claim"), right.expect("right claim")];
    outcomes.sort_unstable();
    assert_eq!(outcomes, [false, true]);
    assert_eq!(kv.value(&notify).as_deref(), Some(OWNER));
    assert_eq!(kv.value(&logical).as_deref(), Some(OWNER));
}

#[tokio::test]
async fn held_names_only_the_claims_recorded_for_the_given_delivery() {
    let (kv, dedup) = dedup();
    let claim = |video: &str| keys::claim(ROOM, video, Some(start()), Category::Target);
    let [orphan, published, legacy, absent] = ["vid-1", "vid-2", "vid-3", "vid-4"].map(claim);
    for (key, value) in [(&orphan, OWNER), (&published, "delivery-9"), (&legacy, "1")] {
        kv.set(key, value, super::NOTIFICATION_TTL)
            .await
            .expect("seed");
    }
    let claims = vec![
        (orphan.clone(), OWNER.to_owned()),
        (published.clone(), "delivery-2".to_owned()),
        (legacy.clone(), "delivery-3".to_owned()),
        (absent, "delivery-4".to_owned()),
    ];
    let held = dedup.held(claims).await.expect("held");
    assert_eq!(held, [(orphan.clone(), OWNER.to_owned())]);
    dedup
        .discard(std::slice::from_ref(&orphan))
        .await
        .expect("discard");
    assert_eq!(kv.value(&orphan), None);
    assert_eq!(kv.value(&published).as_deref(), Some("delivery-9"));
    assert_eq!(kv.value(&legacy).as_deref(), Some("1"));
    assert_eq!(dedup.held(Vec::new()).await.expect("nothing"), Vec::new());
}

#[tokio::test]
async fn logical_skip_releases_notify_claim() {
    let (kv, dedup) = dedup();
    let notify = keys::claim(ROOM, "vid-1", Some(start()), Category::Target);
    let logical = subject().event(ROOM).claim(Some(start()), Category::Target);
    kv.set(&logical, "1", super::NOTIFICATION_TTL)
        .await
        .expect("seed");
    assert!(
        !dedup
            .claim_pair(&notify, &logical, OWNER, &Outstanding::default())
            .await
            .expect("claim")
    );
    assert_eq!(kv.value(&notify), None);
    dedup
        .release(std::slice::from_ref(&logical), "release")
        .await;
    assert!(
        dedup
            .claim_pair(&notify, &logical, OWNER, &Outstanding::default())
            .await
            .expect("reclaim")
    );
}

#[tokio::test]
async fn claim_errors_surface() {
    let (kv, dedup) = dedup();
    kv.fail(true);
    assert!(
        dedup
            .claim_pair("a", "b", OWNER, &Outstanding::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn mark_notified_resets_stale_schedule() {
    let (kv, dedup) = dedup();
    let key = keys::notified("vid-1");
    dedup
        .mark_notified("vid-1", start(), 5)
        .await
        .expect("first");
    dedup
        .mark_notified("vid-1", start(), 3)
        .await
        .expect("same schedule");
    let fields = kv.hash(&key);
    assert_eq!(fields.get("5").map(String::as_str), Some("1"));
    assert_eq!(fields.get("3").map(String::as_str), Some("1"));
    let moved = start() + Duration::minutes(30);
    dedup.mark_notified("vid-1", moved, 1).await.expect("moved");
    let fields = kv.hash(&key);
    assert_eq!(fields.len(), 2);
    assert_eq!(
        fields.get("start_scheduled").map(String::as_str),
        Some("2026-04-14T03:35:00Z")
    );
    assert_eq!(fields.get("1").map(String::as_str), Some("1"));
}

#[tokio::test]
async fn stream_schedule_change_applies_to_every_room() {
    let (_, dedup) = dedup();
    dedup
        .mark_notified("vid-1", start(), 5)
        .await
        .expect("mark");
    let later = start() + Duration::minutes(30);
    let changes = dedup
        .detect_changes(&rooms(&["a", "b"]), subject(), later)
        .await
        .expect("detect");
    assert_eq!(changes.len(), 2);
    assert_eq!(changes["a"].message, "일정이 늦춰졌습니다.");
    assert_eq!(changes["b"].previous_text(), "2026-04-14T03:05:00Z");
    let same = dedup
        .detect_changes(&rooms(&["a"]), subject(), start())
        .await
        .expect("same");
    assert_eq!(same.len(), 0);
}

#[tokio::test]
async fn logical_schedule_change_is_per_room() {
    let (_, dedup) = dedup();
    dedup
        .mark_upcoming(subject().event("a"), start(), now())
        .await
        .expect("mark");
    let earlier = start() - Duration::minutes(10);
    let changes = dedup
        .detect_changes(&rooms(&["a", "b"]), subject(), earlier)
        .await
        .expect("detect");
    assert_eq!(changes.keys().collect::<Vec<_>>(), vec!["a"]);
    assert_eq!(changes["a"].message, "일정이 앞당겨졌습니다.");
}

#[tokio::test]
async fn corrupt_logical_index_is_an_error() {
    let (kv, dedup) = dedup();
    let index = subject().event("a").schedule_index();
    kv.set(&index, "not json", super::NOTIFICATION_TTL)
        .await
        .expect("seed");
    assert!(
        dedup
            .detect_changes(&rooms(&["a"]), subject(), start())
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn schedule_transition_is_claimed_once() {
    let (kv, dedup) = dedup();
    let later = start() + Duration::minutes(30);
    let event = subject().event(ROOM);
    let previous = format_scheduled(start());
    let first = Dedup::clone(&dedup);
    let outstanding = [Outstanding::default(), Outstanding::default()];
    let (left, right) = tokio::join!(
        first.claim_schedule_change(event, later, &previous, OWNER, &outstanding[0]),
        dedup.claim_schedule_change(event, later, &previous, OWNER, &outstanding[1])
    );
    let claimed: Vec<Vec<String>> = <[_; 2]>::from((left, right))
        .into_iter()
        .filter_map(|outcome| outcome.expect("claim"))
        .collect();
    let moved = at("2026-04-14T03:35:00Z");
    let old = at("2026-04-14T03:05:00Z");
    let transition = vec![
        event.room_transition(old, moved),
        event.schedule_transition(old, moved),
    ];
    for key in &transition {
        assert_eq!(kv.value(key).as_deref(), Some(OWNER), "{key}");
    }
    assert_eq!(claimed, vec![transition]);
    let unchanged = dedup
        .claim_schedule_change(event, start(), &previous, OWNER, &Outstanding::default())
        .await
        .expect("unchanged");
    assert_eq!(unchanged, None);
}

#[tokio::test]
async fn schedule_transition_without_history_is_skipped() {
    let (_, dedup) = dedup();
    let outcome = dedup
        .claim_schedule_change(
            subject().event(ROOM),
            start(),
            "",
            OWNER,
            &Outstanding::default(),
        )
        .await
        .expect("claim");
    assert_eq!(outcome, None);
}

#[tokio::test]
async fn upcoming_markers_classify_rooms() {
    let (kv, dedup) = dedup();
    dedup
        .mark_upcoming(subject().event("recent"), start(), now())
        .await
        .expect("recent");
    let old = now() - Duration::minutes(16);
    dedup
        .mark_upcoming(subject().event("stale"), start(), old)
        .await
        .expect("stale");
    let corrupt = subject().event("corrupt").upcoming(start());
    kv.set(
        &corrupt,
        r#"{"notified_at":"yesterday"}"#,
        super::NOTIFICATION_TTL,
    )
    .await
    .expect("corrupt");
    let broken = subject().event("broken").upcoming(start());
    kv.set(&broken, "{", super::NOTIFICATION_TTL)
        .await
        .expect("broken");
    let markers = dedup
        .upcoming_markers(
            &rooms(&["recent", "stale", "corrupt", "broken", "absent"]),
            subject(),
            start(),
            now(),
        )
        .await
        .expect("markers");
    assert_eq!(markers, [true, false, false, false, false]);
}

#[tokio::test]
async fn recently_notified_needs_a_minute_field() {
    let (_, dedup) = dedup();
    dedup
        .mark_notified("vid-1", start(), 0)
        .await
        .expect("mark");
    let ids = rooms(&["vid-1", " vid-1 ", "vid-2", ""]);
    let notified = dedup.recently_notified(&ids).await.expect("notified");
    assert_eq!(
        notified.into_iter().collect::<Vec<_>>(),
        vec!["vid-1".to_owned()]
    );
}
