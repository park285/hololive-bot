use std::collections::BTreeMap;
use std::time::SystemTime;

use hololive_db::postgres::{Json, Querier, Template, ToSql};
use hololive_youtube_canonical::rows::{BATCH_MAX_SIZE, PLACEHOLDER, Rows};
use hololive_youtube_reconcile::content::{self, EntityState};
use serde_json::value::RawValue;

use crate::consumer::clock::stored_clock;
use crate::error::Error;

const UPSERT_CLOCKS: Template =
    Template::asset(include_str!("../../../queries/content_clock_statement.sql"));
pub const CLOCK_COLUMNS: usize = 16;

struct ClockParams<'a> {
    clock: &'a EntityState,
    times: [SystemTime; 3],
    last_absence: Option<i64>,
    slots: i16,
}

impl<'a> ClockParams<'a> {
    fn new(clock: &'a EntityState) -> Result<Self, Error> {
        if matches!(clock.last_positive_coverage, content::Coverage::Empty) {
            return Err(Error::Coverage(content::CoverageError::Empty));
        }
        Ok(Self {
            clock,
            times: [
                stored_clock(clock.first_positive_effective_at),
                stored_clock(clock.clock.last_positive_effective_at),
                stored_clock(clock.clock.last_positive_received_at),
            ],
            last_absence: (clock.last_absence_observation_id != 0)
                .then_some(clock.last_absence_observation_id),
            slots: i16::try_from(clock.consecutive_absence_slots)
                .map_err(|_| Error::Inconsistent("content absence slots exceed smallint"))?,
        })
    }

    fn image(&self) -> impl PartialEq + '_ {
        let clock = self.clock;
        (
            (
                &clock.entity.video_id,
                self.times,
                &clock.last_positive_coverage,
            ),
            (
                &clock.last_positive_value_sha256,
                &clock.last_positive_scope_sha256,
            ),
            (
                clock.clock.last_negative_effective_at,
                clock.last_negative_received_at,
            ),
            (
                clock.first_absence_scheduled_for,
                clock.second_absence_scheduled_for,
            ),
            (
                self.last_absence,
                clock.clock.missing_since_effective_at,
                self.slots,
            ),
            (clock.withdrawn_at, clock.novelty_pending),
        )
    }

    fn values<'b>(
        &'b self,
        coverage: &'b Json<Box<RawValue>>,
    ) -> [&'b (dyn ToSql + Sync); CLOCK_COLUMNS] {
        let clock = self.clock;
        [
            &clock.entity.video_id,
            &self.times[0],
            &self.times[1],
            &self.times[2],
            &clock.last_positive_value_sha256,
            &clock.last_positive_scope_sha256,
            coverage,
            &clock.clock.last_negative_effective_at,
            &clock.last_negative_received_at,
            &clock.first_absence_scheduled_for,
            &clock.second_absence_scheduled_for,
            &self.last_absence,
            &clock.clock.missing_since_effective_at,
            &self.slots,
            &clock.withdrawn_at,
            &clock.novelty_pending,
        ]
    }
}

pub fn clock_unchanged(stored: &EntityState, next: &EntityState) -> Result<bool, Error> {
    let stored = ClockParams::new(stored)?;
    let next = ClockParams::new(next)?;
    Ok(stored.image() == next.image())
}

struct ClockRow<'a> {
    params: ClockParams<'a>,
    coverage: Json<Box<RawValue>>,
}

impl<'a> ClockRow<'a> {
    fn new(clock: &'a EntityState) -> Result<Self, Error> {
        Ok(Self {
            params: ClockParams::new(clock)?,
            coverage: Json(coverage_json(&clock.last_positive_coverage)?),
        })
    }
}

async fn write_batch(querier: &impl Querier, rows: &[ClockRow<'_>]) -> Result<u64, Error> {
    let mut values = Vec::with_capacity(rows.len() * CLOCK_COLUMNS);
    for row in rows {
        values.extend(row.params.values(&row.coverage));
    }
    let statement = UPSERT_CLOCKS.fill(PLACEHOLDER, &Rows::new(rows.len(), CLOCK_COLUMNS));
    querier
        .execute(&statement, &values)
        .await
        .map_err(Error::query("upsert content evidence clocks"))
}

pub async fn persist(
    querier: &impl Querier,
    loaded: &BTreeMap<String, EntityState>,
    clocks: &[EntityState],
) -> Result<u64, Error> {
    let mut rows = Vec::with_capacity(BATCH_MAX_SIZE.min(clocks.len()));
    let mut written = 0;
    for clock in clocks
        .iter()
        .filter(|clock| !clock.last_positive_value_sha256.is_empty())
    {
        let stored = loaded
            .get(&clock.entity.video_id)
            .filter(|stored| !stored.last_positive_value_sha256.is_empty());
        if let Some(stored) = stored
            && clock_unchanged(stored, clock)?
        {
            continue;
        }
        rows.push(ClockRow::new(clock)?);
        if rows.len() == BATCH_MAX_SIZE {
            written += write_batch(querier, &rows).await?;
            rows.clear();
        }
    }
    if !rows.is_empty() {
        written += write_batch(querier, &rows).await?;
    }
    Ok(written)
}

pub(super) fn coverage_json(coverage: &content::Coverage) -> Result<Box<RawValue>, Error> {
    let bytes = coverage.to_json().map_err(Error::Coverage)?;
    RawValue::from_string(String::from_utf8_lossy_owned(bytes)).map_err(|source| Error::Decode {
        action: "marshal content clock coverage",
        source,
    })
}
