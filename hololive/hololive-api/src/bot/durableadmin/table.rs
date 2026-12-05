use std::fmt::Write as _;
use std::io::{self, Write};

use hololive_shared::rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::bot::durability::ManualReviewRow;

const PADDING: usize = 2;
const HEADER: &str = "id\tclient_request_id\tiris_request_id\tattempts\treplay_grants\tcreated_at\tupdated_at\tlast_error\n";

pub(super) fn write_manual_review_rows(
    out: &mut (dyn Write + Send),
    rows: &[ManualReviewRow],
) -> io::Result<()> {
    let mut text = String::from(HEADER);
    for row in rows {
        let _infallible = writeln!(
            text,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.id,
            row.client_request_id,
            row.iris_request_id,
            row.attempts,
            row.operator_replay_grants,
            seconds(row.created_at),
            seconds(row.updated_at),
            row.last_error
        );
    }
    out.write_all(tabulate(&text).as_bytes())
}

fn seconds(at: OffsetDateTime) -> String {
    let utc = at.to_offset(UtcOffset::UTC);
    rfc3339::format(utc.replace_nanosecond(0).unwrap_or(utc))
}

pub(super) fn tabulate(text: &str) -> String {
    let lines: Vec<Vec<&str>> = text
        .split('\n')
        .map(|line| line.split('\t').collect())
        .collect();
    let mut out = String::with_capacity(text.len() * 2);
    let mut widths = Vec::new();
    format_block(&lines, &mut widths, &mut out);
    out
}

fn format_block(lines: &[Vec<&str>], widths: &mut Vec<usize>, out: &mut String) {
    let column = widths.len();
    let mut start = 0;
    let mut this = 0;
    while this < lines.len() {
        if column + 1 >= lines[this].len() {
            this += 1;
            continue;
        }
        write_lines(&lines[start..this], widths, out, false);
        start = this;
        let mut width = 0;
        while this < lines.len() && column + 1 < lines[this].len() {
            width = width.max(cell_width(lines[this][column]) + PADDING);
            this += 1;
        }
        widths.push(width);
        format_block(&lines[start..this], widths, out);
        widths.pop();
        start = this;
    }
    write_lines(&lines[start..], widths, out, column == 0);
}

fn write_lines(lines: &[Vec<&str>], widths: &[usize], out: &mut String, last_block: bool) {
    for (index, line) in lines.iter().enumerate() {
        for (column, cell) in line.iter().enumerate() {
            out.push_str(cell);
            if let Some(width) = widths.get(column) {
                out.extend(std::iter::repeat_n(' ', width - cell_width(cell)));
            }
        }
        if !(last_block && index + 1 == lines.len()) {
            out.push('\n');
        }
    }
}

fn cell_width(cell: &str) -> usize {
    cell.chars().count()
}
