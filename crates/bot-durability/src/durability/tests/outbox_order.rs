use crate::durability::connection::MEDIA_MIGRATION_SQL;
use crate::durability::connection::MIGRATION_SQL;
use hololive_shared::kakaobot::ROOM_PREFIX;
use sqlitedb::rusqlite::{Connection, OptionalExtension, StatementStatus, params};

use crate::durability::{outbox::selection, sql};

const REFERENCE: &str = "
    SELECT candidate.id
    FROM bot_reply_outbox AS candidate
    WHERE candidate.status IN ('pending', 'retryable_pre_dispatch', 'outcome_unknown')
      AND candidate.available_at <= ?1
      AND (?2 IS NULL OR substr(candidate.room_id, 1, length(?2)) = ?2)
      AND NOT EXISTS (
          SELECT 1 FROM bot_reply_outbox AS earlier
          WHERE earlier.room_id = candidate.room_id AND earlier.id < candidate.id
            AND earlier.status IN ('pending','submitting','accepted','retryable_pre_dispatch','outcome_unknown')
      )
    ORDER BY candidate.available_at, candidate.id LIMIT 1";

fn queue() -> Connection {
    let db = Connection::open_in_memory().expect("memory");
    db.execute_batch(MIGRATION_SQL).expect("schema");
    db.execute_batch(MEDIA_MIGRATION_SQL).expect("media schema");
    db
}

fn candidate(db: &Connection, now: i64) -> (Option<i64>, i32, i32) {
    candidate_for(db, now, None)
}

fn candidate_for(db: &Connection, now: i64, prefix: Option<&str>) -> (Option<i64>, i32, i32) {
    let mut ordered = db
        .prepare(&sql::REPLY_OUTBOX_CLAIM_CANDIDATE)
        .expect("candidate");
    let mut heads = db.prepare(&sql::REPLY_OUTBOX_ROOM_HEADS).expect("heads");
    let actual = selection::first_ready(
        &mut ordered.query(params![now, prefix]).expect("due"),
        &mut heads.query(params![now, prefix]).expect("rooms"),
    )
    .expect("find ready reply");
    let mut policy = db.prepare(&sql::REPLY_OUTBOX_CLAIM_POLICY).expect("policy");
    if let Some(id) = actual {
        policy
            .query_row(params![now, 5, 100_000, 100_000, ROOM_PREFIX, id], |_| {
                Ok(())
            })
            .expect("ready room head");
    }
    let mut reference = db.prepare(REFERENCE).expect("reference query");
    let expected: Option<i64> = reference
        .query_row(params![now, prefix], |row| row.get(0))
        .optional()
        .expect("reference");
    assert_eq!(actual, expected, "now={now}");
    let steps = [ordered, heads, policy]
        .iter()
        .map(|s| s.get_status(StatementStatus::VmStep))
        .sum();
    (actual, steps, reference.get_status(StatementStatus::VmStep))
}

fn backlog(db: &Connection, blocked: i64, rooms: i64) {
    db.execute(
        "WITH RECURSIVE seq(n) AS (
             VALUES(0) UNION ALL SELECT n + 1 FROM seq WHERE n < ?1 + ?2
         )
         INSERT INTO bot_reply_outbox
             (message_id, phase, ordinal, room_id, payload, payload_hash, client_request_id,
              status, created_at, updated_at, available_at)
         SELECT 'item-' || n, 'reply', 0, CASE WHEN n <= ?1 THEN 'blocked' ELSE 'room-' || n END,
                '{}', lower(hex(zeroblob(32))), 'request-' || n,
                CASE WHEN n = 0 THEN 'retryable_pre_dispatch' ELSE 'pending' END, 1, 1,
                CASE WHEN n = 0 THEN 1000 WHEN n <= ?1 THEN 10 ELSE 20 END
         FROM seq",
        params![blocked, rooms],
    )
    .expect("queue");
}

#[test]
fn claim_matches_room_order_across_queue_sizes_and_tied_due_times() {
    for (blocked, rooms) in [
        (0, 0),
        (1, 1),
        (15, 1),
        (16, 1),
        (17, 1),
        (47, 1),
        (48, 1),
        (49, 1),
        (63, 3),
        (64, 0),
        (64, 1),
        (65, 63),
        (65, 64),
        (65, 65),
        (512, 128),
        (2048, 70),
    ] {
        let db = queue();
        backlog(&db, blocked, rooms);
        for reverse in [false, true] {
            db.pragma_update(None, "reverse_unordered_selects", reverse)
                .expect("order");
            for now in [0, 10, 20, 1000] {
                candidate(&db, now);
            }
        }
    }
}

#[test]
fn mixed_room_heads_match_reference_when_processing_and_accepted_rows_block_followers() {
    for rooms in [1, 3, 11, 65] {
        let db = queue();
        backlog(&db, 1024, 0);
        db.execute(
            "UPDATE bot_reply_outbox SET
                room_id = 'room-' || (id % ?1), available_at = (id * 47) % 37,
                row_version = row_version + 1,
                status = CASE id % 8
                    WHEN 0 THEN 'manual_review' WHEN 1 THEN 'submitting' WHEN 2 THEN 'accepted'
                    WHEN 3 THEN 'dead' WHEN 4 THEN 'retryable_pre_dispatch'
                    WHEN 5 THEN 'outcome_unknown' WHEN 6 THEN 'handoff_completed' ELSE 'pending' END,
                claim_token = CASE WHEN id % 8 = 1 THEN 'owner' END,
                lease_until = CASE WHEN id % 8 = 1 THEN 1000 END,
                first_attempt_at = 1, iris_request_id = 'iris-' || id,
                accepted_at = CASE WHEN id % 8 = 2 THEN 1 END,
                handoff_next_check_at = CASE WHEN id % 8 = 2 THEN 1000 END",
            [rooms],
        ).expect("mix");
        db.execute_batch("ANALYZE").expect("statistics");
        for now in 0..=37 {
            candidate(&db, now);
        }
    }
}

#[test]
fn official_only_selection_checks_both_candidate_paths_and_keeps_room_heads() {
    for blocked in [0, 1024] {
        let db = queue();
        backlog(&db, blocked, 4);
        db.execute(
            "UPDATE bot_reply_outbox SET room_id =
                CASE WHEN id = ?1 THEN 'KAKAO:upper'
                     WHEN id = ?1 + 1 THEN 'not-kakao:embedded'
                     ELSE 'kakao:group' END,
                row_version = row_version + 1
             WHERE id >= ?1",
            [blocked + 2],
        )
        .expect("routes");
        assert_eq!(
            candidate_for(&db, 20, Some(ROOM_PREFIX)).0,
            Some(blocked + 4)
        );
        db.execute(
            "UPDATE bot_reply_outbox SET available_at=21, row_version=row_version+1 WHERE id=?1",
            [blocked + 4],
        )
        .expect("defer official head");
        assert_eq!(candidate_for(&db, 20, Some(ROOM_PREFIX)).0, None);
        assert_eq!(
            candidate_for(&db, 21, Some(ROOM_PREFIX)).0,
            Some(blocked + 4)
        );
    }
}

#[test]
fn available_first_reply_does_not_scan_all_other_rooms() {
    let steps = |rooms| {
        let db = queue();
        backlog(&db, 0, rooms);
        let (id, steps, _) = candidate(&db, 20);
        assert_eq!(id, Some(2));
        steps
    };
    let small = steps(10);
    let large = steps(10_000);
    assert!(large < small * 2, "steps {small} -> {large}");
}

#[test]
fn one_deferred_room_does_not_make_claim_work_grow_with_its_backlog() {
    let steps = |blocked| {
        let db = queue();
        backlog(&db, blocked, 1);
        let (id, steps, _) = candidate(&db, 20);
        assert_eq!(id, Some(blocked + 2));
        steps
    };
    let small = steps(1000);
    let large = steps(10_000);
    assert!(large < small * 2, "steps {small} -> {large}");
}

#[test]
fn a_wide_queue_keeps_the_cost_of_simultaneous_room_probes_bounded() {
    let db = queue();
    backlog(&db, 10_000, 10_000);
    db.execute_batch("ANALYZE").expect("statistics");
    let (id, steps, reference) = candidate(&db, 20);
    assert_eq!(id, Some(10_002));
    assert!(
        steps * 5 <= reference * 6,
        "steps {steps}, reference {reference}"
    );
}
