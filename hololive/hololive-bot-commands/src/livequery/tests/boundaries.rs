use super::*;

const STALE_LIVE_SETUP: &str = "UPDATE youtube_live_reconciliation_heads
 SET last_live_positive_at=now()-interval '6 minutes',last_live_positive_seen_at=now()-interval '6 minutes';
 INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
 SELECT generation,'livequery01','video_live_check',20,120000,true FROM youtube_collection_projection_generations WHERE status='CURRENT';
 INSERT INTO youtube_video_availability(video_id,channel_id,provider,identity_confirmed,availability,method,evidence_sha256,scheduled_for,effective_at,observed_at,received_at)
 VALUES('livequery01','UC_live_query','youtubejs',true,'PUBLIC_UNAVAILABLE','player_private',repeat('d',64),
 now()-interval '30 seconds',now()-interval '30 seconds',now()-interval '29 seconds',now()-interval '29 seconds');";

type AvailabilityCase = (&'static str, &'static str, Status, Reason, usize);

const AVAILABILITY: [AvailabilityCase; 14] = [
    ("fresh unavailable excludes stale live", "", Status::Complete, Reason::Covered, 0),
    ("fresh positive wins", "UPDATE youtube_live_reconciliation_heads SET last_live_positive_at=now(),last_live_positive_seen_at=now()", Status::Complete, Reason::Covered, 1),
    ("identity missing excludes stale live", "UPDATE youtube_video_availability SET availability='UNKNOWN',method='unknown',unknown_reason='identity_missing',identity_confirmed=false", Status::Complete, Reason::Covered, 0),
    ("expired identity missing blocks again", "UPDATE youtube_video_availability SET availability='UNKNOWN',method='unknown',unknown_reason='identity_missing',identity_confirmed=false,
 effective_at=now()-interval '6 minutes',scheduled_for=now()-interval '6 minutes'", Status::Unavailable, Reason::Stale, 0),
    ("identity mismatch cannot exclude", "UPDATE youtube_video_availability SET availability='UNKNOWN',method='unknown',unknown_reason='identity_mismatch',identity_confirmed=false", Status::Unavailable, Reason::Stale, 0),
    ("expired unavailable blocks again", "UPDATE youtube_video_availability SET effective_at=now()-interval '6 minutes',scheduled_for=now()-interval '6 minutes'", Status::Unavailable, Reason::Stale, 0),
    ("failed recheck blocks again", "UPDATE youtube_video_availability SET availability='UNKNOWN',method='unknown',unknown_reason='request_failed',identity_confirmed=false", Status::Unavailable, Reason::Stale, 0),
    ("wrong channel cannot exclude", "UPDATE youtube_video_availability SET channel_id='UC_other'", Status::Unavailable, Reason::Stale, 0),
    ("missing head remains blocking", "DELETE FROM youtube_live_reconciliation_heads", Status::Unavailable, Reason::Inconsistent, 0),
    ("missing video target cannot exclude", "DELETE FROM youtube_collection_targets WHERE observation_kind='video_live_check'", Status::Unavailable, Reason::Stale, 0),
    ("stale observed clock cannot exclude", "UPDATE youtube_video_availability SET observed_at=now()-interval '6 minutes'", Status::Unavailable, Reason::Stale, 0),
    ("future receipt cannot exclude", "UPDATE youtube_video_availability SET received_at=now()+interval '1 minute'", Status::Unavailable, Reason::Stale, 0),
    ("unavailable pending is retained without blocking", "INSERT INTO youtube_live_pending_ends
 (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('livequery01','UC_live_query','EXPLICIT_END',900003,now(),now(),now(),true,true)", Status::Complete, Reason::Covered, 0),
    ("pending identity mismatch still blocks", "INSERT INTO youtube_live_pending_ends
 (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('livequery01','UC_other','EXPLICIT_END',900003,now(),now(),now(),true,true)", Status::Unavailable, Reason::Inconsistent, 0),
];

#[tokio::test]
async fn availability_evidence_boundaries() {
    for (name, sql, status, reason, items) in AVAILABILITY {
        let steps: Vec<&str> = [COVERAGE, LIVE, STALE_LIVE_SETUP, sql]
            .into_iter()
            .filter(|step| !step.is_empty())
            .collect();
        let fixture = Fixture::new(&steps).await;
        for scope in [Scope::All, member(&[CHANNEL], "")] {
            let snapshot = fixture.query(scope, MAX_ITEMS).await;
            assert_eq!(snapshot.status, status, "{name}");
            assert_eq!(snapshot.channels[0].reason, reason, "{name}");
            assert_eq!(snapshot.items.len(), items, "{name}");
        }
    }
}

#[tokio::test]
async fn display_limit_keeps_extra_item_evidence() {
    let fixture = Fixture::new(&[
        COVERAGE,
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,started_at,lifecycle_origin)
 SELECT 'limit-'||g,'UC_live_query','LIVE','Stream '||g,now(),'observed' FROM generate_series(1,101) g;
 INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_live_positive_at,last_live_positive_seen_at)
 SELECT video_id,'LIVE',now(),now() FROM youtube_live_sessions WHERE channel_id='UC_live_query';",
    ])
    .await;
    let snapshot = fixture.query(member(&[CHANNEL], ""), MAX_ITEMS).await;
    assert_eq!(snapshot.status, Status::Complete);
    assert_eq!(snapshot.items.len(), MAX_ITEMS);
    assert!(snapshot.truncated);
    exec(
        fixture.db.pool(),
        "DELETE FROM youtube_live_reconciliation_heads WHERE video_id='limit-101';DELETE FROM youtube_live_sessions WHERE video_id='limit-101';",
    )
    .await;
    let snapshot = fixture.query(member(&[CHANNEL], ""), MAX_ITEMS).await;
    assert_eq!(snapshot.items.len(), MAX_ITEMS);
    assert!(!snapshot.truncated);
}

#[tokio::test]
async fn all_scope_uses_member_display_name_order() {
    let fixture = Fixture::new(&[COVERAGE, LIVE]).await;
    for (short, korean, want) in [
        ("'쿼리'", "'쿼리 멤버'", "쿼리"),
        ("''", "'쿼리 멤버'", "쿼리 멤버"),
        ("''", "''", "Query Member"),
    ] {
        exec(
            fixture.db.pool(),
            &format!(
                "UPDATE members SET short_korean_name={short}, korean_name={korean} WHERE channel_id='UC_live_query'"
            ),
        )
        .await;
        let snapshot = fixture.query(Scope::All, 1).await;
        assert_eq!(snapshot.items[0].channel_name, want);
    }
}

async fn target_tuples(fixture: &Fixture) -> String {
    let lease = fixture.db.pool().acquire().await.expect("admin lease");
    let row = lease
        .query_one_unprepared(
            "SELECT string_agg(xmin::text||':'||ctid::text,',' ORDER BY subject_key,observation_kind) FROM youtube_collection_targets",
        )
        .await
        .expect("target tuples");
    row.get(0)
}

#[tokio::test]
async fn header_expiry_and_renewal_need_no_target_writes() {
    let fixture = Fixture::new(&[COVERAGE, LIVE]).await;
    let before = target_tuples(&fixture).await;
    exec(
        fixture.db.pool(),
        "UPDATE youtube_collection_projection_generations SET valid_until=now()-interval '1 second' WHERE status='CURRENT'",
    )
    .await;
    let expired = fixture.query(Scope::All, MAX_ITEMS).await;
    assert_eq!(expired.status, Status::Unavailable);
    assert_eq!(expired.channels[0].reason, Reason::InvalidProjection);
    exec(
        fixture.db.pool(),
        "UPDATE youtube_collection_projection_generations SET valid_until=now()+interval '1 hour' WHERE status='CURRENT'",
    )
    .await;
    let renewed = fixture.query(Scope::All, MAX_ITEMS).await;
    assert_eq!(renewed.status, Status::Complete);
    assert_eq!(renewed.items.len(), 1);
    assert_eq!(target_tuples(&fixture).await, before);
}

#[tokio::test]
async fn reads_committed_state_and_coverage_together() {
    let fixture = Fixture::new(&[COVERAGE]).await;
    let mut lease = fixture.db.pool().acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("transaction");
    tx.batch_execute(
        "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,lifecycle_origin) VALUES('atomicquery','UC_live_query','LIVE','Atomic stream','observed');
INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_live_positive_at,last_live_positive_seen_at) VALUES('atomicquery','LIVE',now(),now());
UPDATE youtube_channel_live_checks SET effective_at=now(),received_at=now(),scheduled_for=now(),observed_at=now();",
    )
    .await
    .expect("uncommitted writes");
    let before = fixture.query(Scope::All, 1).await;
    assert_eq!(before.status, Status::Complete);
    assert_eq!(before.items, Vec::new());
    tx.commit().await.expect("commit");
    let after = fixture.query(Scope::All, 1).await;
    assert_eq!(after.status, Status::Complete);
    assert_eq!(after.items.len(), 1);
    let covered = |snapshot: &Snapshot| snapshot.channels[0].covered_at.expect("covered");
    assert!(covered(&after) > covered(&before));
}

#[test]
fn coverage_reason_precedence() {
    let mut facts = INCONSISTENT_STATE | PENDING_END | FUTURE_CLOCK | STALE_LIVE;
    let steps = [
        (Reason::InvalidProjection, PROJECTION_VALID, 0),
        (Reason::Uncollected, TARGETS_COLLECTED, 0),
        (Reason::Inconsistent, 0, INCONSISTENT_STATE),
        (Reason::ConfirmingEnd, 0, PENDING_END),
        (Reason::InvalidClock, 0, FUTURE_CLOCK),
        (Reason::Stale, 0, STALE_LIVE),
        (Reason::Incomplete, 0, 0),
    ];
    for (reason, set, clear) in steps {
        assert_eq!(Reason::from_facts(facts, false), reason);
        facts = (facts | set) & !clear;
    }
    assert_eq!(Reason::from_facts(facts, true), Reason::Covered);
}
