use std::time::{Duration, Instant};

use super::super::{segments, statements};

const SIZE: usize = 2 << 20;
const BUDGET: Duration = Duration::from_secs(5);

fn within_budget(name: &str, sql: &str) {
    let started = Instant::now();
    let split = statements(sql);
    let segmented = segments(sql);
    let elapsed = started.elapsed();
    assert!(
        elapsed < BUDGET,
        "{name}: {elapsed:?} for {} bytes",
        sql.len()
    );
    if split.is_err() {
        assert_eq!(segmented.err(), split.err(), "{name}");
    }
}

#[test]
fn adversarial_inputs_finish_in_linear_time() {
    let half = SIZE / 2;
    let dollar = "$";
    let cases = [
        ("unclosed dollar tags", "$a".repeat(half)),
        (
            "dollar then identifier run",
            format!("{dollar}{}", "a".repeat(SIZE)),
        ),
        (
            "unterminated tag search",
            format!("$a$ {}", "x".repeat(SIZE)),
        ),
        (
            "deep block comment",
            format!("{}{}", "/*".repeat(half / 2), "*/".repeat(half / 2)),
        ),
        ("doubled quotes", format!("'{}'", "''".repeat(half))),
        (
            "escape string backslashes",
            format!("E'{}'", "\\'".repeat(half)),
        ),
        ("separators", ";".repeat(SIZE)),
        (
            "line comments",
            format!("SELECT 1{}", " -- x;\n".repeat(SIZE / 8)),
        ),
        ("many statements", "SELECT 1;".repeat(SIZE / 9)),
        (
            "transaction blocks",
            "BEGIN;SELECT 1;COMMIT;".repeat(SIZE / 22),
        ),
    ];
    for (name, sql) in &cases {
        within_budget(name, sql);
    }
}
