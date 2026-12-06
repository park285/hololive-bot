use std::sync::{Arc, Mutex};

use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Pool, Querier, Statement, ToSql};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

use crate::scheduleposter::{
    Candidate, ChangeTarget, PendingRows, PublishedSchedule, Row, RowStatus, Store, Week,
};

pub const SOPHIA: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
pub const ROLE: &str = "hololive_runtime";

pub fn date(value: &str) -> Date {
    let mut parts = value
        .split('-')
        .map(|part| part.parse::<i32>().expect("date part"));
    let (year, month, day) = (
        parts.next().expect("year"),
        parts.next().expect("month"),
        parts.next().expect("day"),
    );
    Date::from_calendar_date(
        year,
        Month::try_from(u8::try_from(month).expect("month")).expect("month"),
        u8::try_from(day).expect("day"),
    )
    .expect("date")
}

pub fn utc(value: &str, hour: u8) -> OffsetDateTime {
    PrimitiveDateTime::new(date(value), Time::from_hms(hour, 0, 0).expect("time")).assume_utc()
}

pub fn week(start: &str, end: &str) -> Week {
    Week::new(date(start), date(end)).expect("week")
}

pub fn posted() -> OffsetDateTime {
    utc("2026-11-09", 3)
}

pub fn candidate(id: i64, posted_at: OffsetDateTime) -> Candidate {
    Candidate {
        id,
        channel_id: SOPHIA.to_owned(),
        x_user_id: "2054825907916054528".to_owned(),
        post_url: "https://x.com/i/status/1".to_owned(),
        image_url: "https://pbs.twimg.com/media/a.jpg?name=orig".to_owned(),
        text_excerpt: "週間スケジュール".to_owned(),
        posted_at,
    }
}

pub fn row(day: &str, title: &str) -> Row {
    let mut row = Row::new(date(day), RowStatus::Planned, "雑談");
    row.start = "21:00".to_owned();
    row.tz = "JST".to_owned();
    title.clone_into(&mut row.title_ko);
    row
}

pub struct Fixture {
    pub db: TestDatabase,
    pub store: Store,
    pub targets: Arc<Mutex<Vec<ChangeTarget>>>,
}

impl Fixture {
    pub async fn new() -> Self {
        let db = TestDatabase::new().await;
        let targets = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&targets);
        let store = Store::new(db.open_role_pool(ROLE).await)
            .on_changed(move |target| seen.lock().expect("targets").push(target));
        Self { db, store, targets }
    }

    pub fn admin(&self) -> &Pool {
        self.db.pool()
    }

    pub fn take_targets(&self) -> Vec<ChangeTarget> {
        std::mem::take(&mut *self.targets.lock().expect("targets"))
    }

    pub async fn exec(&self, sql: &'static str, params: &[&(dyn ToSql + Sync)]) -> u64 {
        let lease = self.admin().acquire().await.expect("lease");
        lease
            .execute(&Statement::asset(sql), params)
            .await
            .expect("fixture statement")
    }

    pub async fn texts(&self, sql: &'static str) -> Vec<String> {
        let lease = self.admin().acquire().await.expect("lease");
        let rows = lease
            .query(&Statement::asset(sql), &[])
            .await
            .expect("fixture query");
        rows.iter().map(|row| row.get(0)).collect()
    }

    pub async fn insert(&self, candidates: &[Candidate], auto_review: bool) -> u64 {
        self.store
            .insert_candidates(candidates, auto_review)
            .await
            .expect("insert candidates")
    }

    pub async fn confirm(&self, id: i64, start: &str, end: &str) -> i64 {
        let poster = self.store.get(id).await.expect("get");
        self.store
            .confirm(id, poster.revision, week(start, end))
            .await
            .expect("confirm")
    }

    pub async fn confirm_101(&self) -> i64 {
        self.insert(
            &[
                candidate(101, posted()),
                candidate(102, utc("2026-11-06", 3)),
            ],
            false,
        )
        .await;
        self.confirm(101, "2026-11-09", "2026-11-15").await
    }

    pub async fn pending(&self, id: i64, today: &str) -> PendingRows {
        self.store
            .pending_rows(date(today), 10)
            .await
            .expect("pending rows")
            .into_iter()
            .find(|item| item.id == id)
            .expect("pending item")
    }

    pub async fn record(&self, id: i64, today: &str, title: &str) -> bool {
        let item = self.pending(id, today).await;
        self.store
            .record_rows(&item, &[row(today, title)], 0)
            .await
            .expect("record rows")
    }

    pub async fn published(&self, on: &str) -> PublishedSchedule {
        self.store
            .published_rows(SOPHIA, date(on))
            .await
            .expect("published rows")
            .expect("published schedule")
    }

    pub async fn member_id(&self) -> i32 {
        let lease = self.admin().acquire().await.expect("lease");
        let row = lease
            .query_one(
                &Statement::asset("SELECT min(id) FROM members WHERE channel_id = $1"),
                &[&SOPHIA],
            )
            .await
            .expect("member");
        row.get(0)
    }
}
