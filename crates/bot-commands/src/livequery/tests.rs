use std::assert_matches;
use std::time::Duration;

use hololive_db::postgres::{Pool, Querier};
use hololive_dbtest::TestDatabase;

use super::*;

mod boundaries;
mod evidence;
mod pending;

const ROLE: &str = "hololive_runtime";
const CHANNEL: &str = "UC_live_query";

const FIXTURE: &str = "UPDATE members SET is_graduated=true,status='graduated';
 INSERT INTO members(slug,channel_id,english_name,org,sync_source) VALUES('live-query', 'UC_live_query','Query Member','Hololive','manual');
 UPDATE youtube_collection_projection_generations SET status='RETIRED' WHERE status='CURRENT';
 INSERT INTO youtube_collection_projection_generations(status,row_count,projection_sha256,valid_until,activated_at)
 VALUES('CURRENT',2,repeat('a',64),now()+interval '1 hour',now());
 INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled)
 SELECT generation,'UC_live_query',kind,20,120000,true FROM youtube_collection_projection_generations
 CROSS JOIN (VALUES('live_snapshot'),('channel_live_check')) kinds(kind) WHERE status='CURRENT';";

const COVERAGE: &str = "INSERT INTO youtube_channel_live_checks
 (channel_id,provider,outcome,channel_identity_confirmed,evidence_sha256,scheduled_for,effective_at,observed_at,received_at)
 VALUES('UC_live_query','youtubejs','CHANNEL_PAGE',true,repeat('b',64),now()-interval '30 seconds',
 now()-interval '30 seconds',now()-interval '29 seconds',now()-interval '29 seconds');";

const LIVE: &str = "INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,started_at,last_seen_at,lifecycle_origin)
 VALUES('livequery01','UC_live_query','LIVE','Confirmed stream',now()-interval '1 hour',now()+interval '2 days','observed');
 INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_live_positive_at,last_live_positive_seen_at)
 VALUES('livequery01','LIVE',now()-interval '30 seconds',now()-interval '29 seconds');";

const SHARED: &str = "INSERT INTO members(slug,channel_id,english_name,org,sync_source) VALUES
 ('live-query-shared','UC_live_query','Second Name','Hololive','manual'),
 ('live-query-other','UC_other_query','Other Member','VSpo','manual');
 INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled,created_at)
 SELECT projection_generation,'UC_other_query',observation_kind,priority,poll_interval_ms,enabled,created_at FROM youtube_collection_targets WHERE subject_key='UC_live_query';
 INSERT INTO youtube_live_sessions(video_id,channel_id,status,title,started_at,lifecycle_origin) VALUES
 ('livequery02','UC_live_query','LIVE','Second stream',now(),'observed'),('otherquery01','UC_other_query','LIVE','Other stream',now(),'observed');
 INSERT INTO youtube_live_reconciliation_heads(video_id,status,last_live_positive_at,last_live_positive_seen_at)
 SELECT video_id,'LIVE',now(),now() FROM youtube_live_sessions WHERE video_id IN ('livequery02','otherquery01');";

struct Fixture {
    db: TestDatabase,
    repository: Repository,
}

impl Fixture {
    async fn new(steps: &[&str]) -> Self {
        let db = TestDatabase::new().await;
        exec(db.pool(), FIXTURE).await;
        for step in steps {
            exec(db.pool(), step).await;
        }
        let repository = Repository::new(db.open_role_pool(ROLE).await);
        Self { db, repository }
    }

    async fn query(&self, scope: Scope, limit: usize) -> Snapshot {
        self.repository
            .query(&Request { scope, limit })
            .await
            .expect("live query")
    }
}

async fn exec(pool: &Pool, sql: &str) {
    let lease = pool.acquire().await.expect("admin lease");
    lease.batch_execute(sql).await.expect("fixture sql");
}

fn member(channel_ids: &[&str], member_name: &str) -> Scope {
    Scope::Member {
        channel_ids: channel_ids.iter().map(|id| (*id).to_owned()).collect(),
        member_name: member_name.to_owned(),
    }
}

#[tokio::test]
async fn live_item_decodes_timestamps_and_coverage() {
    let fixture = Fixture::new(&[COVERAGE, LIVE]).await;
    let snapshot = fixture.query(Scope::All, MAX_ITEMS).await;
    let item = &snapshot.items[0];
    assert_eq!(item.video_id, "livequery01");
    assert_eq!(item.channel_id, CHANNEL);
    assert_eq!(item.channel_name, "Query Member");
    assert_eq!(item.org, "Hololive");
    assert_eq!(item.title, "Confirmed stream");
    let started = item.started_at.expect("started");
    assert!(snapshot.as_of - started > time::Duration::minutes(59));
    assert!(item.observed_at < snapshot.as_of);
    assert!(snapshot.channels[0].covered_at.is_some());
    assert_eq!(snapshot.reason_counts().get(&Reason::Covered), Some(&1));
}

#[tokio::test]
async fn shared_channel_limit_and_member_scope() {
    let fixture = Fixture::new(&[COVERAGE, LIVE, SHARED]).await;
    for limit in [1, 2, 3] {
        let snapshot = fixture.query(Scope::All, limit).await;
        assert_eq!(snapshot.channels.len(), 1);
        assert_eq!(snapshot.items.len(), limit.min(2));
        assert_eq!(snapshot.truncated, limit < 2);
        assert_eq!(snapshot.items[0].video_id, "livequery02");
        assert_eq!(snapshot.items[0].channel_name, "Query Member / Second Name");
    }
    let resolved = fixture
        .query(member(&["UC_other_query"], "Resolved Member"), 1)
        .await;
    assert_eq!(resolved.items.len(), 1);
    assert_eq!(resolved.items[0].video_id, "otherquery01");
    assert_eq!(resolved.items[0].channel_name, "Resolved Member");
    assert_eq!(resolved.status, Status::Partial);

    let both = fixture
        .query(member(&[CHANNEL, "UC_other_query"], ""), MAX_ITEMS)
        .await;
    assert_eq!(both.channels.len(), 2);
    assert_eq!(both.status, Status::Partial);
    let names: std::collections::BTreeMap<&str, &str> = both
        .items
        .iter()
        .map(|item| (item.video_id.as_str(), item.channel_name.as_str()))
        .collect();
    assert_eq!(
        names,
        std::collections::BTreeMap::from([
            ("livequery01", "Query Member / Second Name"),
            ("livequery02", "Query Member / Second Name"),
            ("otherquery01", "Other Member"),
        ])
    );

    exec(
        fixture.db.pool(),
        "UPDATE members SET is_graduated=true,status='graduated' WHERE channel_id='UC_other_query'",
    )
    .await;
    let graduated = fixture.query(member(&["UC_other_query"], ""), 1).await;
    assert_eq!(graduated.status, Status::Unavailable);
    assert_eq!(graduated.channels[0].reason, Reason::InvalidTarget);
    assert_eq!(graduated.channels[0].channel_id, "UC_other_query");
}

#[tokio::test]
async fn invalid_requests_fail_before_the_database() {
    let fixture = Fixture::new(&[]).await;
    for (scope, limit) in [(Scope::All, 0), (Scope::All, MAX_ITEMS + 1)] {
        let error = fixture.repository.query(&Request { scope, limit }).await;
        assert_matches!(error, Err(Error::InvalidLimit));
    }
    for scope in [member(&[], ""), member(&[CHANNEL, " "], "")] {
        let error = fixture.repository.query(&Request { scope, limit: 1 }).await;
        assert_matches!(error, Err(Error::UnresolvedChannels));
    }
}

#[tokio::test]
async fn query_budget_covers_lock_wait() {
    let fixture = Fixture::new(&[]).await;
    let mut lease = fixture.db.pool().acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("transaction");
    tx.batch_execute("LOCK TABLE youtube_channel_live_checks IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("lock");
    let started = Instant::now();
    let error = fixture
        .repository
        .query(&Request {
            scope: Scope::All,
            limit: 1,
        })
        .await;
    assert_matches!(error, Err(Error::Query(_)));
    assert!(started.elapsed() < Duration::from_secs(3));
    tx.rollback().await.expect("rollback");
}
