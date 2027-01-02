use crate::projection::builder::Builder;
use crate::projection::model::Projection;
use crate::projection::model::TargetReason;
use crate::projection::model::TargetSpec;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hololive_db::postgres::{Pool, Querier, Statement, ToSql, Tx};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::sourceobservation::ObservationKind;
use hololive_shared::sha256::sha256;

use super::super::normalize::truncate_micros;
use super::super::store::load_reasons;
use super::super::{Error, Refreshed, Refresher};

pub const ROLE: &str = "hololive_runtime";
pub const CHANNEL_A: &str = "channel:a";

const VALID_UNTIL: Statement = Statement::asset(
    "SELECT valid_until FROM youtube_collection_projection_generations WHERE generation = $1",
);
const STATUS: Statement = Statement::asset(
    "SELECT status FROM youtube_collection_projection_generations WHERE generation = $1",
);
const GENERATION_COUNT: Statement = Statement::asset(
    "SELECT count(*) FROM youtube_collection_projection_generations WHERE generation = $1",
);
const ALL_GENERATIONS: Statement =
    Statement::asset("SELECT count(*) FROM youtube_collection_projection_generations");
const TARGET_COUNT: Statement = Statement::asset(
    "SELECT count(*) FROM youtube_collection_targets WHERE projection_generation = $1",
);
const ELIGIBILITY: Statement = Statement::asset(
    "SELECT eligibility_version FROM youtube_collection_projection_generations WHERE generation = $1",
);
const REFRESHED_AT: Statement = Statement::asset(
    "SELECT validity_refreshed_at FROM youtube_collection_projection_generations WHERE generation = $1",
);
const CURRENT: Statement = Statement::asset(
    "SELECT generation FROM youtube_collection_projection_generations WHERE status = 'CURRENT'",
);
const TUPLES: Statement = Statement::asset(
    "SELECT 'header', generation::text, xmin::text || ':' || ctid::text
     FROM youtube_collection_projection_generations
     UNION ALL
     SELECT 'target', jsonb_build_array(projection_generation, subject_key, observation_kind)::text,
            xmin::text || ':' || ctid::text
     FROM youtube_collection_targets
     UNION ALL
     SELECT 'reason',
            jsonb_build_array(projection_generation, subject_key, observation_kind, reason_kind, reason_key)::text,
            xmin::text || ':' || ctid::text
     FROM youtube_collection_target_reasons",
);
const MEMBERSHIP: Statement = Statement::asset(
    "SELECT member_since_generation, created_at, not_before FROM youtube_collection_targets
     WHERE projection_generation = $1 AND subject_key = $2 AND observation_kind = $3",
);
const MEMBERSHIP_VALID: Statement =
    Statement::asset("SELECT public.youtube_collection_membership_valid($1, $2, $3, $4, $5)");
const INSERT_PROBE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_target_reasons
         (projection_generation, subject_key, observation_kind, reason_kind, reason_key)
     SELECT projection_generation, subject_key, observation_kind, 'cache_probe', 'probe'
     FROM youtube_collection_targets WHERE projection_generation = $1
     ORDER BY subject_key COLLATE \"C\", observation_kind COLLATE \"C\" LIMIT 1",
);
const DELETE_PROBE: Statement = Statement::asset(
    "DELETE FROM youtube_collection_target_reasons
     WHERE projection_generation = $1 AND reason_kind = 'cache_probe'",
);
const INSERT_LEASE: Statement = Statement::asset(
    "INSERT INTO youtube_collection_job_leases (
         job_key, provider, job_class, collection_job_kind, subject_key,
         projection_generation, poll_interval_ms, slot_state, scheduled_for,
         next_due_at, owner_instance, lease_expires_at
     ) VALUES ($1, 'youtubejs', 'SUBJECT', 'youtubejs_community', $2, $3, 60000, $4, $5, $5, $6, $7)",
);

pub fn projection_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_hours(496_298)
}

pub fn wall_now() -> SystemTime {
    truncate_micros(SystemTime::now())
}

pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

pub fn target(
    subject: &str,
    kind: ObservationKind,
    priority: i16,
    interval: Duration,
) -> TargetSpec {
    TargetSpec {
        subject_key: subject.to_owned(),
        kind,
        priority,
        poll_interval: interval,
        enabled: true,
        not_before: None,
    }
}

pub fn reason(target: &TargetSpec, reason_kind: &str, reason_key: &str) -> TargetReason {
    TargetReason {
        subject_key: target.subject_key.clone(),
        kind: target.kind,
        reason_kind: reason_kind.to_owned(),
        reason_key: reason_key.to_owned(),
    }
}

pub fn capacity_targets(count: usize) -> (Vec<TargetSpec>, Vec<TargetReason>) {
    const KINDS: [ObservationKind; 8] = [
        ObservationKind::CommunityPage,
        ObservationKind::VideoList,
        ObservationKind::ShortsList,
        ObservationKind::LiveSnapshot,
        ObservationKind::ChannelLiveCheck,
        ObservationKind::ChannelProfile,
        ObservationKind::ChannelPhoto,
        ObservationKind::VideoLiveCheck,
    ];
    (0..count)
        .map(|index| {
            let digest = sha256(format!("capacity-subject-{index}").as_bytes());
            let subject = format!("UC{}", hololive_shared::hex::hex(&digest[..11]));
            let spec = target(
                &subject,
                KINDS[index % KINDS.len()],
                50,
                Duration::from_mins(2),
            );
            let why = reason(&spec, "operational_roster", &subject);
            (spec, why)
        })
        .unzip()
}

#[derive(Clone, Debug, Default)]
pub struct Static {
    pub targets: Vec<TargetSpec>,
    pub reasons: Vec<TargetReason>,
    pub failure: Option<&'static str>,
}

impl Static {
    pub fn new(targets: &[TargetSpec], reasons: &[TargetReason]) -> Self {
        Self {
            targets: targets.to_vec(),
            reasons: reasons.to_vec(),
            failure: None,
        }
    }

    pub fn failing(message: &'static str) -> Self {
        Self {
            failure: Some(message),
            ..Self::default()
        }
    }
}

impl Builder for Static {
    fn build(
        &self,
        _: &Tx<'_>,
        _: SystemTime,
    ) -> impl Future<Output = Result<Projection, Error>> + Send {
        std::future::ready(match self.failure {
            Some(message) => Err(Error::Input {
                action: "test input",
                source: message.into(),
            }),
            None => Ok(Projection {
                targets: self.targets.clone(),
                reasons: self.reasons.clone(),
            }),
        })
    }
}

pub fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

pub async fn must_refresh(
    refresher: &mut Refresher,
    builder: &impl Builder,
    now: SystemTime,
) -> Refreshed {
    refresher
        .refresh(builder, now, deadline())
        .await
        .unwrap_or_else(|error| panic!("refresh: {}", chain(&error)))
}

pub struct Fixture {
    pub db: TestDatabase,
    pub runtime: Pool,
}

pub type Tuples = HashMap<(String, String), String>;
pub type Scope<'a> = (&'a [&'a str], bool, &'a str, i32);

pub struct Membership {
    pub member_since: i64,
    pub created_at: SystemTime,
    pub not_before: Option<SystemTime>,
}

impl Fixture {
    pub async fn new() -> Self {
        let db = TestDatabase::new().await;
        let runtime = db.open_role_pool(ROLE).await;
        Self { db, runtime }
    }

    pub fn refresher(&self, validity: Duration) -> Refresher {
        Refresher::new(self.runtime.clone(), validity).expect("refresher")
    }

    pub async fn exec(&self, statement: &Statement, params: &[&(dyn ToSql + Sync)]) -> u64 {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        lease
            .execute(statement, params)
            .await
            .unwrap_or_else(|error| panic!("admin exec: {}", chain(&error)))
    }

    pub async fn batch(&self, sql: &str) {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        lease
            .batch_execute(sql)
            .await
            .unwrap_or_else(|error| panic!("admin batch: {}", chain(&error)));
    }

    async fn one<T>(&self, statement: &Statement, params: &[&(dyn ToSql + Sync)]) -> T
    where
        T: for<'a> hololive_db::postgres::FromSql<'a>,
    {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        let row = lease
            .query_one(statement, params)
            .await
            .unwrap_or_else(|error| panic!("admin query: {}", chain(&error)));
        row.get(0)
    }

    pub async fn valid_until(&self, generation: i64) -> SystemTime {
        self.one(&VALID_UNTIL, &[&generation]).await
    }

    pub async fn status(&self, generation: i64) -> String {
        self.one(&STATUS, &[&generation]).await
    }

    pub async fn generation_exists(&self, generation: i64) -> bool {
        self.one::<i64>(&GENERATION_COUNT, &[&generation]).await > 0
    }

    pub async fn generation_count(&self) -> i64 {
        self.one(&ALL_GENERATIONS, &[]).await
    }

    pub async fn target_count(&self, generation: i64) -> i64 {
        self.one(&TARGET_COUNT, &[&generation]).await
    }

    pub async fn eligibility(&self, generation: i64) -> i64 {
        self.one(&ELIGIBILITY, &[&generation]).await
    }

    pub async fn refreshed_at(&self, generation: i64) -> Option<SystemTime> {
        self.one(&REFRESHED_AT, &[&generation]).await
    }

    pub async fn current(&self) -> i64 {
        self.one(&CURRENT, &[]).await
    }

    pub async fn tuples(&self) -> Tuples {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        let rows = lease.query(&TUPLES, &[]).await.expect("tuples");
        rows.iter()
            .map(|row| ((row.get(0), row.get(1)), row.get(2)))
            .collect()
    }

    pub async fn changed_since(&self, before: &Tuples) -> BTreeMap<String, usize> {
        changed(before, &self.tuples().await)
    }

    pub async fn stored_reasons(&self, generation: i64) -> Vec<TargetReason> {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        let mut reasons = load_reasons(&lease, generation)
            .await
            .expect("load reasons");
        reasons.sort_by(|left, right| {
            (&left.subject_key, &left.reason_key).cmp(&(&right.subject_key, &right.reason_key))
        });
        reasons
    }

    pub async fn membership(&self, generation: i64, spec: &TargetSpec) -> Membership {
        let lease = self.db.pool().acquire().await.expect("admin lease");
        let row = lease
            .query_one(
                &MEMBERSHIP,
                &[&generation, &spec.subject_key, &spec.kind.as_str()],
            )
            .await
            .expect("membership");
        Membership {
            member_since: row.get(0),
            created_at: row.get(1),
            not_before: row.get(2),
        }
    }

    pub async fn membership_valid(&self, scope: Scope<'_>, proof: i64) -> bool {
        let (kinds, exact, subject, count) = scope;
        self.one(
            &MEMBERSHIP_VALID,
            &[&kinds, &exact, &subject, &count, &proof],
        )
        .await
    }

    pub async fn insert_lease(&self, key: &str, generation: i64, active_until: Option<SystemTime>) {
        let (state, owner) = match active_until {
            Some(_) => ("ACTIVE", Some("collector-a")),
            None => ("IDLE", None),
        };
        self.exec(
            &INSERT_LEASE,
            &[
                &key,
                &CHANNEL_A,
                &generation,
                &state,
                &projection_now(),
                &owner,
                &active_until,
            ],
        )
        .await;
    }

    pub async fn reasons_reloaded(
        &self,
        refresher: &mut Refresher,
        builder: &impl Builder,
        now: SystemTime,
    ) -> bool {
        let generation = self.current().await;
        assert_eq!(
            self.exec(&INSERT_PROBE, &[&generation]).await,
            1,
            "probe needs a target"
        );
        let result = must_refresh(refresher, builder, now).await;
        assert_eq!(
            result.generation, generation,
            "probe needs an unchanged generation"
        );
        self.exec(&DELETE_PROBE, &[&generation]).await == 0
    }
}

fn changed(before: &Tuples, after: &Tuples) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let updated = after
        .iter()
        .filter(|(key, version)| before.get(*key) != Some(version))
        .map(|(key, _)| key);
    let removed = before.keys().filter(|key| !after.contains_key(*key));
    for (table, _) in updated.chain(removed) {
        *counts.entry(table.clone()).or_insert(0) += 1;
    }
    counts
}

pub fn only(entries: &[(&str, usize)]) -> BTreeMap<String, usize> {
    entries
        .iter()
        .map(|(table, count)| ((*table).to_owned(), *count))
        .collect()
}
