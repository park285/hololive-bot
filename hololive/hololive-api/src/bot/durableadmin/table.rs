use std::io::{self, Write};

use hololive_shared::rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::bot::durability::ManualReviewRow;

const PADDING: usize = 2;
const HEADER: [&str; 8] = [
    "id",
    "client_request_id",
    "iris_request_id",
    "attempts",
    "replay_grants",
    "created_at",
    "updated_at",
    "last_error",
];

pub(super) fn write_manual_review_rows(
    out: &mut (dyn Write + Send),
    rows: &[ManualReviewRow],
) -> io::Result<()> {
    let body = rows.iter().map(|row| {
        [
            row.id.to_string(),
            row.client_request_id.clone(),
            row.iris_request_id.clone(),
            row.attempts.to_string(),
            row.operator_replay_grants.to_string(),
            seconds(row.created_at),
            seconds(row.updated_at),
            row.last_error.clone(),
        ]
    });
    let table: Vec<[String; 8]> = std::iter::once(HEADER.map(str::to_owned))
        .chain(body)
        .collect();
    out.write_all(tabulate(&table).as_bytes())
}

fn seconds(at: OffsetDateTime) -> String {
    let utc = at.to_offset(UtcOffset::UTC);
    rfc3339::format(utc.replace_nanosecond(0).unwrap_or(utc))
}

pub(super) fn tabulate<const N: usize>(rows: &[[String; N]]) -> String {
    let mut widths = [0; N];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            out.push_str(cell);
            if column + 1 < N {
                let pad = widths[column] + PADDING - cell.chars().count();
                out.extend(std::iter::repeat_n(' ', pad));
            }
        }
        out.push('\n');
    }
    out
}
