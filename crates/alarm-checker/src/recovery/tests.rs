use std::assert_matches;
use std::sync::Arc;
use std::time::SystemTime;

use hololive_alarm_core::ledger::{self, Candidate, CandidateOutcome};
use time::{Duration, OffsetDateTime};

use super::terminated;
use crate::Error;
use crate::build::notification;
use crate::scan::Streams;
use crate::testing::{Alarm, Database, TestKv, at, shared, stream, upcoming};

const NOW: &str = "2026-05-24T10:00:00Z";

fn candidate(start: OffsetDateTime) -> Candidate {
    Candidate {
        dedupe_key: "key".to_owned(),
        channel_id: "UCchannel".to_owned(),
        notification: notification("room-a", &upcoming("v1", start), 5, None),
    }
}

fn current(stream: hololive_alarm_core::payload::Stream) -> Streams {
    Streams::from([("UCchannel".to_owned(), vec![stream])])
}

#[test]
fn candidates_end_when_started_live_past_or_rescheduled() {
    let now = at(NOW);
    let start = now + Duration::minutes(5);
    assert_eq!(
        terminated(&candidate(now), None, now),
        Some(CandidateOutcome::Expired)
    );
    assert_eq!(terminated(&candidate(start), None, now), None);
    let live = current(stream("v1", "live", start));
    assert_eq!(
        terminated(&candidate(start), Some(&live), now),
        Some(CandidateOutcome::StreamEnded)
    );
    let past = current(stream("v1", "past", start));
    assert_eq!(
        terminated(&candidate(start), Some(&past), now),
        Some(CandidateOutcome::StreamEnded)
    );
    let moved = current(upcoming("v1", start + Duration::minutes(10)));
    assert_eq!(
        terminated(&candidate(start), Some(&moved), now),
        Some(CandidateOutcome::ScheduleChanged)
    );
    let unrelated = current(stream("v9", "live", start));
    assert_eq!(terminated(&candidate(start), Some(&unrelated), now), None);
}

async fn outcomes(database: &Database) -> Vec<(String, String)> {
    database
        .rows(
            "SELECT room_id::text, outcome FROM alarm_upcoming_candidates ORDER BY room_id",
            &[],
        )
        .await
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(room, outcome)| ((*room).to_owned(), (*outcome).to_owned()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_candidates_recover_until_unsubscribed_or_ended() {
    let database = Database::new().await;
    database
        .subscribe(&[
            Alarm::live("room-a", "UCchannel"),
            Alarm::live("room-b", "UCchannel"),
        ])
        .await;
    let state = shared(&database.pool, Arc::new(TestKv::default()));
    let now = at(NOW);
    let start = now + Duration::minutes(30);
    let source = upcoming("v1", start);
    let selected = [
        notification("room-a", &source, 5, None),
        notification("room-b", &source, 5, None),
    ];
    state
        .unstaged
        .stage(&state.ledger, "UCchannel", now, &selected)
        .await
        .expect("stage");
    database
        .exec("DELETE FROM alarms WHERE room_id = 'room-b'", &[])
        .await;
    let later = now + Duration::minutes(1);
    let recovered = state.recover(None, later).await.expect("recover");
    assert_eq!(recovered, vec![selected[0].clone()]);
    assert_eq!(
        outcomes(&database).await,
        pairs(&[("room-a", "pending"), ("room-b", "subscription_removed")])
    );
    let live = current(stream("v1", "live", start));
    assert_eq!(
        state
            .recover(Some(&live), later + Duration::seconds(2))
            .await
            .expect("ended"),
        Vec::new()
    );
    assert_eq!(
        outcomes(&database).await,
        pairs(&[
            ("room-a", "stream_ended"),
            ("room-b", "subscription_removed")
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_stage_is_flushed_before_the_next_check() {
    let database = Database::new().await;
    database
        .subscribe(&[Alarm::live("room-a", "UCchannel")])
        .await;
    let state = shared(&database.pool, Arc::new(TestKv::default()));
    let now = at(NOW);
    let selected = [notification(
        "room-a",
        &upcoming("v1", now + Duration::minutes(30)),
        5,
        None,
    )];
    database
        .exec(
            "ALTER TABLE alarm_upcoming_candidates RENAME TO unavailable_candidates",
            &[],
        )
        .await;
    let failed = state
        .unstaged
        .stage(&state.ledger, "UCchannel", now, &selected)
        .await;
    assert_matches!(
        failed,
        Err(Error::Ledger {
            source: ledger::Error::Db(_),
            ..
        }),
        "{failed:?}",
    );
    state
        .unstaged
        .flush(&state.ledger)
        .await
        .expect_err("table still unavailable");
    database
        .exec(
            "ALTER TABLE unavailable_candidates RENAME TO alarm_upcoming_candidates",
            &[],
        )
        .await;
    state.unstaged.flush(&state.ledger).await.expect("flush");
    assert_eq!(outcomes(&database).await, pairs(&[("room-a", "pending")]));
    let selected_at: SystemTime = database
        .rows("SELECT selected_at FROM alarm_upcoming_candidates", &[])
        .await[0]
        .get(0);
    assert_eq!(selected_at, SystemTime::from(now));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreign_channel_stage_is_rejected_without_a_replay() {
    let database = Database::new().await;
    let state = shared(&database.pool, Arc::new(TestKv::default()));
    let now = at(NOW);
    let selected = [notification(
        "room-a",
        &upcoming("v1", now + Duration::minutes(30)),
        5,
        None,
    )];
    let error = state
        .unstaged
        .stage(&state.ledger, "UCother", now, &selected)
        .await
        .expect_err("foreign channel");
    assert_eq!(
        error.to_string(),
        "stage selected candidates: stage upcoming channel: alarm dispatch ledger: upcoming candidate channel identity mismatch"
    );
    state
        .unstaged
        .flush(&state.ledger)
        .await
        .expect("nothing to replay");
    assert_eq!(outcomes(&database).await, pairs(&[]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resubscribed_room_recovers_its_unpublished_candidate() {
    let database = Database::new().await;
    database
        .subscribe(&[Alarm::live("room-a", "UCchannel")])
        .await;
    let state = shared(&database.pool, Arc::new(TestKv::default()));
    let now = at(NOW);
    let selected = [notification(
        "room-a",
        &upcoming("v1", now + Duration::minutes(30)),
        5,
        None,
    )];
    state
        .unstaged
        .stage(&state.ledger, "UCchannel", now, &selected)
        .await
        .expect("stage");
    database
        .exec("DELETE FROM alarms WHERE room_id = 'room-a'", &[])
        .await;
    assert_eq!(
        state
            .recover(None, now + Duration::seconds(1))
            .await
            .expect("removed"),
        Vec::new()
    );
    database
        .subscribe(&[Alarm::live("room-a", "UCchannel")])
        .await;
    state
        .unstaged
        .stage(
            &state.ledger,
            "UCchannel",
            now + Duration::seconds(2),
            &selected,
        )
        .await
        .expect("restage");
    assert_eq!(
        state
            .recover(None, now + Duration::seconds(2))
            .await
            .expect("restored"),
        selected
    );
}
