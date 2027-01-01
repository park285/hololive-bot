use std::collections::BTreeSet;
use std::time::Duration;

use hololive_db::postgres::{Statement, Template};

pub(super) const ROOM_PAUSE: Statement =
    Statement::asset(include_str!("../queries/handoff_room_pause.sql"));

pub(super) const ERROR_CHARS: usize = 500;

pub(super) fn compose(
    template: &'static str,
    placeholder: &str,
    fragment: &'static str,
) -> Statement {
    Template::asset(template).fill(placeholder, &Template::asset(fragment))
}

pub(super) fn millis(span: Duration) -> i64 {
    i64::try_from(span.as_millis()).unwrap_or(i64::MAX)
}

pub(super) fn truncated(text: &str) -> String {
    if text.chars().count() <= ERROR_CHARS {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(ERROR_CHARS - 3).collect();
    cut.push_str("...");
    cut
}

pub(super) fn sorted_unique(ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    ids.into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
