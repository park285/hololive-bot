use crate::durability::connection::MIGRATION_NAME;
use crate::durability::connection::MIGRATION_SQL;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::hex::hex;
use hololive_shared::sha256::sha256;
use sqlitedb::Migration;
use sqlitedb::rusqlite::params;

use super::fixture::{self, LEASE, MESSAGE, TOKEN, entry};
use super::outbox::settlement;
use crate::durability::{
    IrisAvailability, ManualReviewOutcome, OperatorDecision, ReplyAcceptance, ReplyClaimStep,
    ReplyInsertOutcome, ReplyOutboxEntry, Store, SubmitStatus,
};

const ALBUM: &str = r#"{"kind":"images","thread_id":"7"}"#;
const OLD_ALBUM: &str = r#"{"kind":"images","images":["/wAB","BAU="],"thread_id":"7"}"#;
const OLD_TEXT: &str = r#"{"kind":"text","message":"이전 문구"}"#;
const OLD_SINGLE: &str = r#"{"kind":"image","image":"/wAB","image_content_type":"image/png"}"#;

fn album(ordinal: u64) -> ReplyOutboxEntry {
    ReplyOutboxEntry {
        images: vec![
            Bytes::from_static(&[255, 0, 1]),
            Bytes::from_static(&[4, 5]),
        ],
        ..entry(MESSAGE, ordinal, ALBUM)
    }
}

async fn seed_before_images_were_split(path: &std::path::Path) {
    let store = Store::open_with(
        path.to_owned(),
        &[Migration::from_static(MIGRATION_NAME, MIGRATION_SQL)],
    )
    .await
    .expect("old schema");
    store.write(|tx, now| {
        for (ordinal, payload, status) in [(0, OLD_ALBUM, "pending"), (1, OLD_TEXT, "pending"), (2, OLD_SINGLE, "handoff_completed")] {
            let item = entry(MESSAGE, ordinal, payload);
            tx.execute("INSERT INTO bot_reply_outbox(message_id, phase, ordinal, room_id, payload, payload_hash, client_request_id, status, available_at, created_at, updated_at) VALUES (?1,'reply',?2,?3,?4,?5,?6,?7,?8,?8,?8)",
                params![item.message_id, i64::try_from(ordinal).unwrap(), item.room_id, (status == "pending").then_some(payload), hex(&sha256(payload.as_bytes())), item.client_request_id, status, now])?;
        }
        Ok(())
    }).await.expect("old replies");
    store.close().await.expect("close old writer");
}

#[tokio::test]
async fn replies_from_before_images_were_split_are_held_unchanged_and_never_sent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("durable/bot.db");
    seed_before_images_were_split(&path).await;
    let store = Store::open(path).await.unwrap();
    let repo = fixture::outbox_with(&store);
    for _ in 0..2 {
        assert!(matches!(
            repo.claim_step(TOKEN, LEASE, || Some(IrisAvailability::Ready))
                .await
                .unwrap(),
            ReplyClaimStep::Reviewed
        ));
    }
    assert!(repo.claim(TOKEN, LEASE).await.unwrap().is_none());
    let mut finished = entry(
        MESSAGE,
        2,
        r#"{"kind":"image","image_content_type":"image/png"}"#,
    );
    finished.images.push(Bytes::from_static(&[255, 0, 1]));
    assert_eq!(
        repo.insert(&finished).await.unwrap(),
        ReplyInsertOutcome::PayloadDiverged
    );
    store.read(|db, _| {
        for (ordinal, payload) in [(0, OLD_ALBUM), (1, OLD_TEXT)] {
            assert!(db.query_one("SELECT status='manual_review' AND payload=?2 AND attempts=0 AND first_attempt_at IS NULL AND last_error='invalid_reply_media' FROM bot_reply_outbox WHERE ordinal=?1",
                params![ordinal, payload], |row| row.get::<_, bool>(0))?);
        }
        assert!(db.query_one("SELECT count(*)=1 AND max(status)='handoff_completed' AND max(payload) IS NULL FROM bot_reply_outbox WHERE ordinal=2", [], |row| row.get::<_, bool>(0))?);
        Ok(())
    }).await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn an_empty_original_rejects_both_individual_and_paired_inserts() {
    let fixture = fixture::open().await;
    let repo = fixture.outbox();
    let mut invalid = album(1);
    invalid.images[1] = Bytes::new();
    assert!(repo.insert(&invalid).await.is_err());
    assert!(repo.insert_pair(&[album(0), invalid]).await.is_err());
    assert_eq!(
        fixture
            .int("SELECT count(*) FROM bot_reply_outbox", vec![])
            .await,
        0
    );
    assert_eq!(blob_count(&fixture).await, 0);
}

#[tokio::test]
async fn loading_an_album_uses_its_key_without_sorting_other_replies() {
    use super::store::query_plan;
    use crate::durability::sql;
    let fixture = fixture::open().await;
    for seeded in [false, true] {
        if seeded {
            fixture.exec("WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<256) INSERT INTO bot_reply_outbox(message_id,phase,ordinal,room_id,payload,payload_hash,client_request_id,status,available_at,created_at,updated_at,media_count) SELECT 'msg-'||i,'reply',0,'room',iif(i<=240,NULL,'{}'),printf('%.64c','a'),'request-'||i,iif(i<=240,'dead','pending'),1,1,1,2 FROM ids", vec![]).await;
            fixture.exec("INSERT INTO bot_reply_outbox_media SELECT id, p, zeroblob(128) FROM bot_reply_outbox CROSS JOIN (SELECT 0 AS p UNION ALL SELECT 1) WHERE id > 240", vec![]).await;
            fixture.exec("ANALYZE", vec![]).await;
        }
        let plan = query_plan(&fixture, sql::REPLY_OUTBOX_MEDIA_READ, vec![250.into()])
            .await
            .join(" ");
        assert!(
            plan.contains("SEARCH bot_reply_outbox_media") && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
    }
}
async fn blob_count(fixture: &fixture::Fixture) -> i64 {
    fixture
        .int(
            "SELECT count(*) FROM bot_reply_outbox_media WHERE typeof(data)='blob'",
            vec![],
        )
        .await
}

#[tokio::test]
async fn paired_writes_and_media_claims_are_atomic_and_order_sensitive() {
    let fixture = fixture::open().await;
    let outbox = fixture.outbox();
    let body = album(1);
    let headline = entry(MESSAGE, 0, r#"{"kind":"text","message":"headline"}"#);
    fixture.exec("CREATE TRIGGER fail_last_image BEFORE INSERT ON bot_reply_outbox_media WHEN NEW.position=1 BEGIN SELECT RAISE(ABORT, 'write failure'); END", vec![]).await;
    let pair = [headline, body];
    assert!(outbox.insert_pair(&pair).await.is_err());
    assert_eq!(
        fixture
            .int("SELECT count(*) FROM bot_reply_outbox", vec![])
            .await,
        0
    );
    assert_eq!(blob_count(&fixture).await, 0);
    fixture.exec("DROP TRIGGER fail_last_image", vec![]).await;
    outbox.insert_pair(&pair).await.expect("insert pair");
    let head = outbox.claim(TOKEN, LEASE).await.unwrap().unwrap();
    assert_eq!(head.ordinal, 0);
    super::handoff::complete_handoff(&fixture, &outbox, &head).await;
    let mut reversed = album(1);
    reversed.images.reverse();
    assert_eq!(
        outbox.insert(&reversed).await.unwrap(),
        ReplyInsertOutcome::PayloadDiverged
    );
    let claim = outbox.claim(TOKEN, LEASE).await.unwrap().unwrap();
    assert_eq!(claim.images, pair[1].images);
    assert_eq!(claim.payload, ALBUM);
    assert!(
        !outbox
            .settle(&settlement(claim.id, "stale", SubmitStatus::Dead))
            .await
            .unwrap()
    );
    assert_eq!(blob_count(&fixture).await, 2);
    super::handoff::complete_handoff(&fixture, &outbox, &claim).await;
    assert_eq!(blob_count(&fixture).await, 0);
    assert_eq!(
        outbox.insert(&pair[1]).await.unwrap(),
        ReplyInsertOutcome::AlreadyRecorded
    );
    assert_eq!(blob_count(&fixture).await, 0);
}

async fn discard_review(fixture: &fixture::Fixture, outbox_id: i64) {
    assert_eq!(blob_count(fixture).await, 2);
    let decision = OperatorDecision {
        outbox_id,
        actor: fixture::OPERATOR.to_owned(),
        reason: "cancel".to_owned(),
    };
    assert_eq!(
        fixture
            .store
            .discard_manual_review(&decision, "not_found")
            .await
            .unwrap(),
        ManualReviewOutcome::Discarded
    );
    assert_eq!(blob_count(fixture).await, 0);
}

#[tokio::test]
async fn media_survives_uncertainty_and_acceptance_until_a_fenced_terminal_decision() {
    for status in [
        SubmitStatus::OutcomeUnknown,
        SubmitStatus::RetryablePreDispatch,
        SubmitStatus::ManualReview,
        SubmitStatus::Dead,
        SubmitStatus::PermanentConflict,
        SubmitStatus::Delivered,
    ] {
        let fixture = fixture::open().await;
        let outbox = fixture.outbox();
        let claim = fixture::claim_one(&outbox, &album(0)).await;
        assert!(
            outbox
                .settle(&settlement(claim.id, TOKEN, status))
                .await
                .unwrap()
        );
        match status {
            SubmitStatus::OutcomeUnknown | SubmitStatus::RetryablePreDispatch => {
                super::outbox::advance_retry(&fixture, claim.id).await;
                let next = outbox.claim(TOKEN, LEASE).await.unwrap().unwrap();
                assert_eq!(next.images, claim.images);
                assert_eq!(next.client_request_id, claim.client_request_id);
                assert!(
                    outbox
                        .settle_accepted(&ReplyAcceptance {
                            id: next.id,
                            claim_token: TOKEN,
                            iris_request_id: "iris-request",
                            first_check: Duration::from_millis(1)
                        })
                        .await
                        .unwrap()
                );
                assert_eq!(blob_count(&fixture).await, 2);
            }
            SubmitStatus::ManualReview => discard_review(&fixture, claim.id).await,
            _ => assert_eq!(blob_count(&fixture).await, 0),
        }
    }
}

const ALBUM_DAMAGE: [(&str, i64); 8] = [
    (
        "UPDATE bot_reply_outbox SET media_count=0,row_version=row_version+1 WHERE ordinal=0 AND room_id='room-1'",
        2,
    ),
    (
        "UPDATE bot_reply_outbox SET media_count=NULL,row_version=row_version+1 WHERE room_id='room-1'",
        2,
    ),
    (
        "UPDATE bot_reply_outbox SET media_count=1,row_version=row_version+1 WHERE room_id='room-1'",
        2,
    ),
    (
        r#"UPDATE bot_reply_outbox SET payload='{"kind":"text"}',media_count=0,row_version=row_version+1 WHERE room_id='room-1'"#,
        2,
    ),
    ("DELETE FROM bot_reply_outbox_media WHERE position=1", 1),
    (
        "UPDATE bot_reply_outbox_media SET position=2 WHERE position=0",
        2,
    ),
    (
        "UPDATE bot_reply_outbox_media SET data=x'AA' WHERE position=1",
        2,
    ),
    (
        "UPDATE bot_reply_outbox_media SET data=x'' WHERE position=0",
        2,
    ),
];

#[tokio::test]
async fn broken_album_is_held_without_spending_attempts_or_blocking_another_room() {
    for (damage, remaining) in ALBUM_DAMAGE {
        let fixture = fixture::open().await;
        let repo = fixture.outbox();
        let mut next = entry("message:good", 0, r#"{"kind":"text","message":"good"}"#);
        next.room_id = "other-room".into();
        repo.insert_pair(&[album(0), next.clone()]).await.unwrap();
        fixture.exec(damage, vec![]).await;
        assert!(matches!(
            repo.claim_step("unused", LEASE, || Some(IrisAvailability::Ready))
                .await
                .unwrap(),
            ReplyClaimStep::Reviewed
        ));
        let held = fixture
            .store
            .manual_review_deliveries(fixture::nonzero(2))
            .await
            .unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].evidence, "invalid_reply_media");
        assert_eq!(held[0].attempts, 0);
        assert_eq!(fixture.int("SELECT count(*) FROM bot_reply_outbox WHERE status='manual_review' AND first_attempt_at IS NULL AND claim_token IS NULL AND lease_until IS NULL AND payload IS NOT NULL", vec![]).await, 1);
        let good = repo.claim(TOKEN, LEASE).await.unwrap().unwrap();
        assert_eq!(good.client_request_id, next.client_request_id);
        super::handoff::complete_handoff(&fixture, &repo, &good).await;
        assert_eq!(blob_count(&fixture).await, remaining);
        assert!(repo.claim(TOKEN, LEASE).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn damaged_media_counts_cannot_spend_replay_grants_or_prevent_discard() {
    for damage in [
        "UPDATE bot_reply_outbox SET media_count=0,row_version=row_version+1",
        "UPDATE bot_reply_outbox SET media_count=NULL,row_version=row_version+1",
    ] {
        let mut fixture = fixture::open().await;
        let repo = fixture.outbox();
        let claim = fixture::claim_one(&repo, &album(0)).await;
        assert!(
            repo.settle(&settlement(claim.id, TOKEN, SubmitStatus::ManualReview))
                .await
                .unwrap()
        );
        let first = fixture
            .int("SELECT first_attempt_at FROM bot_reply_outbox", vec![])
            .await;
        let grant = OperatorDecision {
            outbox_id: claim.id,
            actor: fixture::OPERATOR.into(),
            reason: "verified".into(),
        };
        assert_eq!(
            fixture.store.grant_manual_replay(&grant).await.unwrap(),
            ManualReviewOutcome::Replayed
        );
        fixture.exec(damage, vec![]).await;
        drop(repo);
        fixture.store.close().await.unwrap();
        fixture.store = Store::open(fixture.path.clone()).await.unwrap();
        assert!(matches!(
            fixture
                .outbox()
                .claim_step("unused", LEASE, || Some(IrisAvailability::Ready))
                .await
                .unwrap(),
            ReplyClaimStep::Reviewed
        ));
        assert_eq!(fixture.int("SELECT count(*) FROM bot_reply_outbox WHERE status='manual_review' AND attempts=1 AND first_attempt_at=?1 AND operator_replay_grants=1 AND last_error='invalid_reply_media'", vec![first.into()]).await, 1);
        assert_eq!(fixture.int("SELECT count(*) FROM bot_reply_outbox_replay_audit WHERE event_type='replayed'", vec![]).await, 0);
        discard_review(&fixture, claim.id).await;
    }
}

#[tokio::test]
async fn upgrade_releases_previously_stranded_blobs_but_keeps_live_ones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("durable/bot.db");
    let old = Store::open_with(
        path.clone(),
        &[
            Migration::from_static(MIGRATION_NAME, MIGRATION_SQL),
            Migration::from_static(
                "0002_reply_media.sql",
                crate::durability::connection::MEDIA_MIGRATION_SQL,
            ),
        ],
    )
    .await
    .unwrap();
    let repo = fixture::outbox_with(&old);
    repo.insert_pair(&[album(0), album(1)]).await.unwrap();
    old.write(|tx, _| {
        tx.execute("UPDATE bot_reply_outbox SET media_count=0,row_version=row_version+1 WHERE ordinal=0", [])?;
        tx.execute("UPDATE bot_reply_outbox SET payload=NULL,status='dead',row_version=row_version+1 WHERE ordinal=0", [])?;
        assert_eq!(tx.query_row("SELECT count(*) FROM bot_reply_outbox_media", [], |r|r.get::<_,i64>(0))?,4);
        Ok(())
    }).await.unwrap();
    drop(repo);
    old.close().await.unwrap();
    let store = Store::open(path).await.unwrap();
    store
        .read(|db, _| {
            assert_eq!(
                db.query_row("SELECT count(*) FROM bot_reply_outbox_media", [], |r| r
                    .get::<_, i64>(0))?,
                2
            );
            Ok(())
        })
        .await
        .unwrap();
    let live = fixture::outbox_with(&store)
        .claim(TOKEN, LEASE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.images, album(1).images);
    store.close().await.unwrap();
}

#[tokio::test]
async fn missing_media_with_an_empty_parent_count_is_not_a_text_reply() {
    let fixture = fixture::open().await;
    let repo = fixture.outbox();
    repo.insert(&album(0)).await.unwrap();
    fixture
        .exec("DELETE FROM bot_reply_outbox_media", vec![])
        .await;
    fixture
        .exec(
            "UPDATE bot_reply_outbox SET media_count=0,row_version=row_version+1",
            vec![],
        )
        .await;
    assert!(matches!(
        repo.claim_step(TOKEN, LEASE, || Some(IrisAvailability::Ready))
            .await
            .unwrap(),
        ReplyClaimStep::Reviewed
    ));
    assert_eq!(fixture.int("SELECT count(*) FROM bot_reply_outbox WHERE status='manual_review' AND attempts=0 AND first_attempt_at IS NULL", vec![]).await,1);
}

#[tokio::test]
async fn media_database_failure_is_not_a_review_decision() {
    let fixture = fixture::open().await;
    let repo = fixture.outbox();
    repo.insert(&album(0)).await.unwrap();
    fixture
        .exec(
            "ALTER TABLE bot_reply_outbox_media RENAME TO unavailable_media",
            vec![],
        )
        .await;
    assert!(
        repo.claim_step(TOKEN, LEASE, || Some(IrisAvailability::Ready))
            .await
            .is_err()
    );
    fixture
        .exec(
            "ALTER TABLE unavailable_media RENAME TO bot_reply_outbox_media",
            vec![],
        )
        .await;
    let claim = repo.claim(TOKEN, LEASE).await.unwrap().unwrap();
    assert_eq!(claim.attempts, 1);
    assert_eq!(claim.images, album(0).images);
}
