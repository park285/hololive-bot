use std::time::SystemTime;

use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::eventgrade::{
    BOARD_KIND_SCORE, Binding, CatalogObservation, Chapter, CutoffObservation, Rank, Score,
};
use hololive_shared::postgres::{Pool, Querier, Statement, ToSql};
use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

const INSERT: Statement = Statement::asset(
    "WITH bumped AS (
        UPDATE event_grade_regions SET published_seq = published_seq + 1 WHERE region = $1 RETURNING published_seq
    )
    INSERT INTO event_grade_observations(region,seq,schema_version,kind,job_key,scheduled_for,owner_instance,fence_epoch,target_generation,started_at,observed_at,published_at,payload)
    SELECT $1, published_seq, 1, $2::text, 'test:' || published_seq, $3::timestamptz, 'collector-c:test', 1,
           CASE WHEN $2::text = 'cutoff' THEN 1 END, $3::timestamptz, $4::timestamptz, statement_timestamp(), $5::text::jsonb
    FROM bumped RETURNING seq",
);
const APPLIED: Statement =
    Statement::asset("SELECT applied_seq FROM event_grade_consumer_offsets WHERE region = $1");
const TARGETS: Statement = Statement::asset(
    "SELECT c.chapter_id FROM event_grade_chapters c JOIN event_grade_catalogs g USING(region,observed_at)
     WHERE region=$1 AND NOT c.binding_conflicted AND starts_at<=statement_timestamp() AND ends_at>statement_timestamp()
       AND observed_at BETWEEN statement_timestamp()-interval '2 minutes' AND statement_timestamp()
     UNION ALL
     SELECT c.chapter_id FROM event_grade_chapters c
     WHERE c.region=$1 AND NOT c.binding_conflicted
       AND greatest(c.event_ends_at,c.reveals_at) BETWEEN statement_timestamp()-interval '24 hours' AND statement_timestamp()
       AND NOT EXISTS (SELECT 1 FROM event_grade_borders b
                       WHERE (b.region,b.event_id,b.chapter_id)=(c.region,c.event_id,c.chapter_id)
                         AND b.board_kind='marathon_score' AND b.is_final)
     ORDER BY 1",
);
const SNAPSHOT: Statement = Statement::asset(
    "SELECT coalesce(array_agg(rank ORDER BY rank),'{}'),coalesce(array_agg(score ORDER BY rank),'{}')
     FROM event_grade_borders
     WHERE (region,event_id,chapter_id)=('jp',$1,$2) AND board_kind='marathon_score' AND is_final=$3",
);
const SEED_REQUEST: Statement = Statement::asset(
    "INSERT INTO event_grade_requests(room_id,user_id,region,event_id,chapter_id,board_kind,score)
     SELECT $1,$2,region,event_id,chapter_id,'marathon_score',$3
     FROM event_grade_chapters WHERE region='jp' AND event_id=$4 AND chapter_id=$5
     RETURNING id",
);
const OUTCOME: Statement = Statement::asset(
    "SELECT coalesce(outcome,''), published_at IS NOT NULL, coalesce(dispatch_rejection,'')
     FROM event_grade_requests WHERE id = $1",
);

pub struct Fixture {
    _db: TestDatabase,
    pub admin: Pool,
    pub worker: Pool,
}

pub fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_millisecond(now.millisecond())
        .expect("millisecond")
}

pub fn chapter(id: &str, end: OffsetDateTime) -> Chapter {
    let at = |offset: Duration| Timestamp::new(end + offset).expect("rfc3339 range");
    Chapter {
        event_id: id.to_owned(),
        chapter_id: format!("{id}-chapter"),
        event_type: "relay".to_owned(),
        starts_at: at(-Duration::hours(4)),
        ends_at: at(Duration::ZERO),
        event_ends_at: at(Duration::minutes(1)),
        reveals_at: at(Duration::minutes(2)),
    }
}

pub fn catalog(chapters: &[Chapter]) -> CatalogObservation {
    CatalogObservation {
        chapters: chapters.to_vec(),
        bindings: chapters
            .iter()
            .map(|chapter| Binding {
                event_id: chapter.event_id.clone(),
                chapter_id: chapter.chapter_id.clone(),
            })
            .collect(),
        conflicts: Vec::new(),
        quarantine_missing: false,
    }
}

pub const LADDER: [(i32, i64); 4] = [(100, 130), (1000, 70), (5000, 20), (500, 100)];

pub fn cutoff(chapter: &Chapter, is_final: bool, ranks: &[(i32, i64)]) -> CutoffObservation {
    CutoffObservation {
        event_id: chapter.event_id.clone(),
        chapter_id: chapter.chapter_id.clone(),
        board_kind: BOARD_KIND_SCORE.to_owned(),
        is_final: Some(is_final),
        ranks: ranks
            .iter()
            .map(|(rank, score)| Rank {
                rank: *rank,
                score: Some(Score(*score)),
            })
            .collect(),
    }
}

impl Fixture {
    pub async fn new() -> Self {
        let db = TestDatabase::new().await;
        let admin = db.open_pool().await;
        let worker = db.open_role_pool("hololive_alarm_worker").await;
        Self {
            _db: db,
            admin,
            worker,
        }
    }

    pub async fn exec(&self, statement: &'static str, params: &[&(dyn ToSql + Sync)]) {
        let lease = self.admin.acquire().await.expect("admin lease");
        lease
            .execute(&Statement::asset(statement), params)
            .await
            .expect("admin statement");
    }

    pub async fn publish(
        &self,
        kind: &str,
        (started, observed): (OffsetDateTime, OffsetDateTime),
        payload: &str,
    ) -> i64 {
        let lease = self.admin.acquire().await.expect("admin lease");
        let (started, observed) = (SystemTime::from(started), SystemTime::from(observed));
        lease
            .query_one(&INSERT, &[&"jp", &kind, &started, &observed, &payload])
            .await
            .expect("publish observation")
            .get(0)
    }

    pub async fn catalog(&self, observed: OffsetDateTime, body: &CatalogObservation) -> i64 {
        let payload = serde_json::to_string(body).expect("catalog json");
        self.publish("catalog", (observed, observed), &payload)
            .await
    }

    pub async fn cutoff(&self, observed: OffsetDateTime, body: &CutoffObservation) -> i64 {
        self.cutoff_at(observed, observed, body).await
    }

    pub async fn cutoff_at(
        &self,
        started: OffsetDateTime,
        observed: OffsetDateTime,
        body: &CutoffObservation,
    ) -> i64 {
        let payload = serde_json::to_string(body).expect("cutoff json");
        self.publish("cutoff", (started, observed), &payload).await
    }

    pub async fn applied(&self) -> i64 {
        let lease = self.admin.acquire().await.expect("admin lease");
        lease
            .query_one(&APPLIED, &[&"jp"])
            .await
            .expect("applied seq")
            .get(0)
    }

    pub async fn targets(&self) -> Vec<String> {
        let lease = self.admin.acquire().await.expect("admin lease");
        lease
            .query(&TARGETS, &[&"jp"])
            .await
            .expect("collection targets")
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    pub async fn snapshot(&self, chapter: &Chapter, is_final: bool) -> (Vec<i32>, Vec<i64>) {
        let lease = self.admin.acquire().await.expect("admin lease");
        let row = lease
            .query_one(
                &SNAPSHOT,
                &[&chapter.event_id, &chapter.chapter_id, &is_final],
            )
            .await
            .expect("border snapshot");
        (row.get(0), row.get(1))
    }

    pub async fn request(&self, user: &str, score: i64, chapter: &Chapter) -> i64 {
        let lease = self.admin.acquire().await.expect("admin lease");
        lease
            .query_one(
                &SEED_REQUEST,
                &[
                    &"room-1",
                    &user,
                    &score,
                    &chapter.event_id,
                    &chapter.chapter_id,
                ],
            )
            .await
            .expect("seed request")
            .get(0)
    }

    pub async fn count(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> i64 {
        let lease = self.admin.acquire().await.expect("admin lease");
        lease
            .query_one(&Statement::asset(sql), params)
            .await
            .expect("count")
            .get(0)
    }

    pub async fn outcome(&self, id: i64) -> (String, bool, String) {
        let lease = self.admin.acquire().await.expect("admin lease");
        let row = lease
            .query_one(&OUTCOME, &[&id])
            .await
            .expect("request outcome");
        (row.get(0), row.get(1), row.get(2))
    }
}
