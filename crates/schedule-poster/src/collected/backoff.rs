use std::collections::HashMap;

use aws_lc_rs::digest::{Context, SHA256};
use hololive_api_shared::scheduleposter::Row;
use time::{Date, Duration, OffsetDateTime};

const MAX_ENTRIES: usize = 512;
const COOLDOWN_STEPS: [Duration; 4] = [
    Duration::minutes(10),
    Duration::minutes(30),
    Duration::hours(2),
    Duration::hours(6),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RowKey {
    poster_id: i64,
    fingerprint: [u8; 32],
}

#[derive(Clone, Copy)]
struct Entry {
    attempts: u32,
    retry_after: OffsetDateTime,
}

#[derive(Default)]
pub struct CollectedBackoff {
    week_start: Option<Date>,
    entries: HashMap<RowKey, Entry>,
}

impl CollectedBackoff {
    pub(super) fn prune_week(&mut self, week_start: Date) {
        if self.week_start != Some(week_start) {
            self.entries.clear();
            self.week_start = Some(week_start);
        }
    }

    pub(super) fn is_cooling(&self, poster_id: i64, row: &Row, now: OffsetDateTime) -> bool {
        let key = row_key(poster_id, row);
        self.entries
            .get(&key)
            .is_some_and(|entry| now < entry.retry_after)
    }

    pub(super) fn record_failure(&mut self, poster_id: i64, row: &Row, now: OffsetDateTime) {
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.retain(|_, entry| now < entry.retry_after);
        }
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.clear();
        }
        let key = row_key(poster_id, row);
        let next_attempts = self
            .entries
            .get(&key)
            .map_or(1, |entry| entry.attempts.saturating_add(1));
        let idx = usize::try_from(next_attempts.saturating_sub(1))
            .unwrap_or(COOLDOWN_STEPS.len() - 1)
            .min(COOLDOWN_STEPS.len() - 1);
        self.entries.insert(
            key,
            Entry {
                attempts: next_attempts,
                retry_after: now + COOLDOWN_STEPS[idx],
            },
        );
    }

    pub(super) fn clear_row(&mut self, poster_id: i64, row: &Row) {
        self.entries.remove(&row_key(poster_id, row));
    }

    pub(super) fn clear_poster(&mut self, poster_id: i64) {
        self.entries.retain(|key, _| key.poster_id != poster_id);
    }
}

fn row_key(poster_id: i64, row: &Row) -> RowKey {
    let mut ctx = Context::new(&SHA256);
    ctx.update(row.source_text.as_bytes());
    for badge in &row.badges {
        ctx.update(b"\x1f");
        ctx.update(badge.as_bytes());
    }
    let digest = ctx.finish();
    let fingerprint: [u8; 32] = digest
        .as_ref()
        .try_into()
        .expect("SHA-256 digest is 32 bytes");
    RowKey {
        poster_id,
        fingerprint,
    }
}
