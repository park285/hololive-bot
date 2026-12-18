mod budget;
mod golden;
mod properties;

use super::{Construct, Segment, SplitError, segments, statements};

type StatementCase = (&'static str, &'static [&'static str]);
type SegmentCase = (&'static str, Vec<Segment<'static>>);

fn split(sql: &str) -> Vec<&str> {
    statements(sql).expect("split")
}

fn segment(transactional: bool, statements: &[&'static str]) -> Segment<'static> {
    Segment {
        transactional,
        statements: statements.to_vec(),
    }
}

const STATEMENT_CASES: [StatementCase; 11] = [
    (
        "CREATE INDEX CONCURRENTLY foo ON t (c)",
        &["CREATE INDEX CONCURRENTLY foo ON t (c)"],
    ),
    (
        "CREATE INDEX CONCURRENTLY foo ON t (c);\nCOMMENT ON INDEX foo IS 'x';",
        &[
            "CREATE INDEX CONCURRENTLY foo ON t (c)",
            "COMMENT ON INDEX foo IS 'x'",
        ],
    ),
    (
        "INSERT INTO t(b) VALUES ('a; b; c'); SELECT 1;",
        &["INSERT INTO t(b) VALUES ('a; b; c')", "SELECT 1"],
    ),
    (
        "INSERT INTO t(b) VALUES ('it''s; fine'); SELECT 2;",
        &["INSERT INTO t(b) VALUES ('it''s; fine')", "SELECT 2"],
    ),
    (
        "DO $$\nBEGIN\n    CREATE TYPE x AS ENUM ('A', 'B');\nEND $$;\nSELECT 3;",
        &[
            "DO $$\nBEGIN\n    CREATE TYPE x AS ENUM ('A', 'B');\nEND $$",
            "SELECT 3",
        ],
    ),
    (
        "SELECT 1; -- trailing; comment\nSELECT 2;",
        &["SELECT 1", "-- trailing; comment\nSELECT 2"],
    ),
    (
        "SELECT 1 /* a; b */ ; SELECT 2;",
        &["SELECT 1 /* a; b */", "SELECT 2"],
    ),
    (
        "SELECT 1 /* outer /* inner */ still; outer */; SELECT 2;",
        &["SELECT 1 /* outer /* inner */ still; outer */", "SELECT 2"],
    ),
    (
        "SELECT E'a\\';b'; SELECT 5;",
        &["SELECT E'a\\';b'", "SELECT 5"],
    ),
    ("SELECT 1;;  \n ; SELECT 2; \n", &["SELECT 1", "SELECT 2"]),
    (
        "CREATE TABLE \"weird;name\" (id int); SELECT 4;",
        &["CREATE TABLE \"weird;name\" (id int)", "SELECT 4"],
    ),
];

#[test]
fn statements_split_on_top_level_semicolons_only() {
    for (sql, want) in STATEMENT_CASES {
        assert_eq!(split(sql), want, "{sql:?}");
    }
}

#[test]
fn statements_follow_postgres_lexical_rules() {
    assert_eq!(split("SELECT 1; -- closing note"), ["SELECT 1"]);
    assert_eq!(split("/* only */ ; SELECT 1"), ["SELECT 1"]);
    assert_eq!(
        split("SELECT a$b$c; SELECT 2"),
        ["SELECT a$b$c", "SELECT 2"]
    );
    assert_eq!(split("SELECT $1$; SELECT 2"), ["SELECT $1$", "SELECT 2"]);
    assert_eq!(
        split("DO $태그$ BEGIN; END $태그$; SELECT 1"),
        ["DO $태그$ BEGIN; END $태그$", "SELECT 1"]
    );
    assert_eq!(
        split("SELECT xE'a\\'; SELECT 2"),
        ["SELECT xE'a\\'", "SELECT 2"]
    );
    assert_eq!(split("SELECT\u{a0}1;\u{a0}"), ["SELECT\u{a0}1", "\u{a0}"]);
}

#[test]
fn statements_reject_unterminated_constructs() {
    let cases = [
        ("SELECT 'open", Construct::StringLiteral, 7),
        ("SELECT E'open\\'", Construct::StringLiteral, 7),
        ("SELECT \"open", Construct::QuotedIdentifier, 7),
        ("SELECT 1 /* a /* b */", Construct::BlockComment, 9),
        ("DO $x$ BEGIN END $y$", Construct::DollarQuote, 3),
    ];
    for (sql, construct, offset) in cases {
        assert_eq!(
            statements(sql),
            Err(SplitError::Unterminated { construct, offset }),
            "{sql:?}"
        );
    }
}

#[test]
fn segments_group_statements_by_transaction_block() {
    let cases: [SegmentCase; 5] = [
        (
            "CREATE TABLE a(id int);\nCREATE TABLE b(id int);",
            vec![segment(
                false,
                &["CREATE TABLE a(id int)", "CREATE TABLE b(id int)"],
            )],
        ),
        (
            "BEGIN;\nCREATE TABLE a(id int);\nINSERT INTO a VALUES (1);\nCOMMIT;",
            vec![segment(
                true,
                &["CREATE TABLE a(id int)", "INSERT INTO a VALUES (1)"],
            )],
        ),
        (
            "BEGIN;\nCREATE TABLE a(id int);\nCOMMIT;\nCOMMENT ON TABLE a IS 'x';",
            vec![
                segment(true, &["CREATE TABLE a(id int)"]),
                segment(false, &["COMMENT ON TABLE a IS 'x'"]),
            ],
        ),
        (
            "BEGIN;\nCOMMIT;\nSELECT 1;",
            vec![segment(false, &["SELECT 1"])],
        ),
        (
            "SELECT 0;\nBEGIN;\nSELECT 1;\nCOMMIT;\nBEGIN;\nSELECT 2;\nCOMMIT;",
            vec![
                segment(false, &["SELECT 0"]),
                segment(true, &["SELECT 1"]),
                segment(true, &["SELECT 2"]),
            ],
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(segments(sql).expect("segments"), want, "{sql:?}");
    }
}

#[test]
fn segments_recognize_control_keyword_forms() {
    let cases: [SegmentCase; 5] = [
        (
            "-- header\n/* block /* nested */ note */\nBEGIN;\nSELECT 1;\nCOMMIT;",
            vec![segment(true, &["SELECT 1"])],
        ),
        (
            "begin transaction;\nSELECT 1;\ncommit work;",
            vec![segment(true, &["SELECT 1"])],
        ),
        (
            "START TRANSACTION;\nSELECT 1;\nEND;",
            vec![segment(true, &["SELECT 1"])],
        ),
        (
            "DO $$\nBEGIN\n    PERFORM 1;\nEND $$;",
            vec![segment(false, &["DO $$\nBEGIN\n    PERFORM 1;\nEND $$"])],
        ),
        (
            "BEGIN;\nSELECT 'CONCURRENTLY';\n/* CONCURRENTLY */ SELECT 1;\nDO $$ BEGIN RAISE NOTICE 'CONCURRENTLY'; END $$;\nCOMMIT;",
            vec![segment(
                true,
                &[
                    "SELECT 'CONCURRENTLY'",
                    "/* CONCURRENTLY */ SELECT 1",
                    "DO $$ BEGIN RAISE NOTICE 'CONCURRENTLY'; END $$",
                ],
            )],
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(segments(sql).expect("segments"), want, "{sql:?}");
    }
}

#[test]
fn segments_reject_unreplayable_control() {
    let cases = [
        ("BEGIN;\nSELECT 1;", SplitError::MissingCommit),
        ("SELECT 1;\nCOMMIT;", SplitError::CommitWithoutBegin),
        (
            "BEGIN;\nBEGIN;\nSELECT 1;\nCOMMIT;",
            SplitError::NestedBegin,
        ),
        (
            "BEGIN;\nCREATE INDEX CONCURRENTLY i ON t(c);\nCOMMIT;",
            SplitError::ConcurrentlyInBlock,
        ),
        (
            "BEGIN;\nSELECT 1;\nROLLBACK;",
            SplitError::UnsupportedControl("ROLLBACK".to_owned()),
        ),
        (
            "BEGIN;\nSAVEPOINT sp1;\nCOMMIT;",
            SplitError::UnsupportedControl("SAVEPOINT".to_owned()),
        ),
        (
            "BEGIN ISOLATION LEVEL SERIALIZABLE;\nSELECT 1;\nCOMMIT;",
            SplitError::UnsupportedControlForm("BEGIN ISOLATION LEVEL SERIALIZABLE".to_owned()),
        ),
        ("PREPARE q AS SELECT 1;", SplitError::TopLevelPrepare),
        (
            "BEGIN;\nSET CONSTRAINTS ALL DEFERRED;\nCOMMIT;",
            SplitError::ConstraintsAll,
        ),
        (
            "BEGIN;\nSELECT 1;\nCOMMIT tranſaction;",
            SplitError::UnsupportedControlForm("COMMIT TRANſACTION".to_owned()),
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(segments(sql), Err(want), "{sql:?}");
    }
}

#[test]
fn control_after_vertical_tab_or_form_feed_is_still_control() {
    let cases = [
        (
            "BEGIN;\nSELECT 1;\n\x0cROLLBACK;",
            SplitError::UnsupportedControl("ROLLBACK".to_owned()),
        ),
        (
            "BEGIN;\n\x0bSAVEPOINT sp1;\nCOMMIT;",
            SplitError::UnsupportedControl("SAVEPOINT".to_owned()),
        ),
        ("\x0cBEGIN;\nSELECT 1;", SplitError::MissingCommit),
        (
            "BEGIN;\n\x0b\x0cSET CONSTRAINTS ALL DEFERRED;\nCOMMIT;",
            SplitError::ConstraintsAll,
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(segments(sql), Err(want), "{sql:?}");
    }
}

#[test]
fn concurrently_inside_identifiers_is_not_the_keyword() {
    let sql = "BEGIN;\nSELECT x$concurrently, \"CONCURRENTLY\";\nCOMMIT;";
    assert_eq!(
        segments(sql).expect("segments"),
        [segment(true, &["SELECT x$concurrently, \"CONCURRENTLY\""])]
    );
}

#[test]
fn control_keywords_glued_to_quoted_identifiers_are_still_control() {
    let cases = [
        (
            "BEGIN;\nSAVEPOINT\"sp1\";\nCOMMIT;",
            SplitError::UnsupportedControl("SAVEPOINT".to_owned()),
        ),
        (
            "BEGIN;\nRELEASE\"sp1\";\nCOMMIT;",
            SplitError::UnsupportedControl("RELEASE".to_owned()),
        ),
        (
            "PREPARE\"q\"(int) AS SELECT $1;",
            SplitError::TopLevelPrepare,
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(segments(sql), Err(want), "{sql}");
    }
}

#[test]
fn bare_controls_accept_at_most_one_noise_word() {
    let cases = [
        ("BEGIN WORK WORK;\nSELECT 1;\nCOMMIT;", "BEGIN WORK WORK"),
        (
            "BEGIN WORK TRANSACTION;\nSELECT 1;\nCOMMIT;",
            "BEGIN WORK TRANSACTION",
        ),
        ("BEGIN;\nSELECT 1;\nCOMMIT WORK WORK;", "COMMIT WORK WORK"),
        (
            "START TRANSACTION WORK;\nSELECT 1;\nCOMMIT;",
            "START TRANSACTION WORK",
        ),
    ];
    for (sql, form) in cases {
        assert_eq!(
            segments(sql),
            Err(SplitError::UnsupportedControlForm(form.to_owned())),
            "{sql}"
        );
    }
    for sql in [
        "BEGIN WORK;\nSELECT 1;\nEND TRANSACTION;",
        "START TRANSACTION;\nSELECT 1;\nCOMMIT WORK;",
    ] {
        assert_eq!(
            segments(sql),
            Ok(vec![segment(true, &["SELECT 1"])]),
            "{sql}"
        );
    }
}
