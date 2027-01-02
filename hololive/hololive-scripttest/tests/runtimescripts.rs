#[cfg(test)]
mod set_iris_base_url {
    use hololive_scripttest::{Cmd, Harness, perm, read, succeeds};

    #[test]
    fn writes_owner_only_file_without_leaking() {
        const SECRET_URL: &str = "https://user:secret@iris.internal.example/path?token=abc";
        let h = Harness::new();
        let dir = h.temp_dir().join("runtime-config");
        let out = h.bash(
            &Cmd::new(r#""$SCRIPTTEST_ROOT/scripts/runtime/set-iris-base-url.sh" "$1""#)
                .arg(SECRET_URL)
                .env("RUNTIME_CONFIG_DIR", &dir)
                .env("IRIS_TRANSPORT", "h3"),
        );
        succeeds("set-iris-base-url", &out);
        for leaked in [SECRET_URL, "user:secret", "token=abc"] {
            assert!(
                !out.stdout.contains(leaked),
                "stdout leaked {leaked:?}: {}",
                out.stdout
            );
        }
        let target = dir.join("iris_base_url");
        let mode = perm(&target);
        assert!(
            mode == 0o600 || mode == 0o400,
            "iris_base_url mode = {mode:o}, want 600 or 400"
        );
        assert_eq!(read(&target).trim_end_matches('\n'), SECRET_URL);
    }
}

#[cfg(test)]
mod hotpath {
    use hololive_scripttest::{Cmd, Harness, fails, path, read, succeeds};

    #[test]
    fn identifies_current_claims_and_excludes_observer_traffic() {
        let h = Harness::new();
        let ledger = path("crates/alarm-core/src/ledger/queries");
        let alarm = read(ledger.join("claim_due.sql")).replace(
            "/* fragment:ready_predicate */",
            &read(ledger.join("delivery_ready_predicate.sql")),
        );
        let youtube = read(path(
            "crates/alarm-youtube/src/youtube/queries/fanout_claim.sql",
        ));
        for (target, query) in [("alarm_dispatch", alarm), ("youtube_outbox", youtube)] {
            let classify = |query: &str| {
                h.bash(
                    &Cmd::new(
                        r#". "$SCRIPTTEST_ROOT/scripts/runtime/lib/pg-hotpath-claim-window.sh"
claim_query_matches_target "$1" "$2""#,
                    )
                    .arg(target)
                    .arg(query),
                )
            };
            succeeds(target, &classify(&query));
            fails("plan", &classify(&format!("EXPLAIN {query}")));
            fails(
                "observer",
                &classify(&format!("{query} hololive-pg-hotpath-stats-observer")),
            );
        }
    }

    #[test]
    fn print_sql_resolves_every_hotpath_input() {
        let h = Harness::new();
        let out = h.bash(&Cmd::new(
            r#""$SCRIPTTEST_ROOT/scripts/runtime/pg-hotpath-explain-snapshot.sh" --print-sql"#,
        ));
        succeeds("print-sql", &out);
        for name in [
            "alarm-dispatch-claim-explain",
            "youtube-outbox-claim-explain",
            "dead-tuples-autovacuum",
            "claim-statement-window",
        ] {
            assert!(
                out.stdout.contains(&format!("-- {name}.sql\n")),
                "{name} missing: {}",
                out.stdout
            );
        }
        assert!(
            !out.stdout.contains("/* fragment:"),
            "unresolved fragment: {}",
            out.stdout
        );
    }
}

#[cfg(test)]
mod alarm_dispatch {
    use hololive_scripttest::{Cmd, Harness, Output, executable, path, read, succeeds};

    fn retention(h: &Harness, status: &str, days: &str, limit: &str) -> Output {
        let bin = h.temp_dir();
        executable(bin.join("psql"), "cat\n");
        h.bash(
            &Cmd::new(
                r#""$SCRIPTTEST_ROOT/scripts/runtime/alarm-dispatch-outbox-retention.sh" "$1" "$2" "$3""#,
            )
            .arg(status)
            .arg(days)
            .arg(limit)
            .env("DATABASE_URL", "stub")
            .bin(bin),
        )
    }

    #[test]
    fn retention_runs_the_worker_queries() {
        let h = Harness::new();
        let queries = path("crates/alarm-core/src/ledger/queries");
        let orphans = read(queries.join("delete_orphan_events.sql"));
        for status in ["sent", "dlq", "quarantined", "cancelled"] {
            let out = retention(&h, status, "90", "1000");
            succeeds(status, &out);
            let deliveries =
                read(queries.join(format!("alarm_dispatch_retention_delete_{status}.sql")));
            for query in [&deliveries, &orphans] {
                assert!(
                    out.stdout.contains(query.as_str()),
                    "{status} does not run the worker query {query}: {out}"
                );
            }
            assert_eq!(
                out.stdout.matches("(90, 1000);").count(),
                2,
                "{status}: {out}"
            );
        }
    }

    #[test]
    fn retention_uses_the_same_decimal_numbers_for_the_guard_and_sql() {
        let h = Harness::new();
        for (days, limit) in [("0009", "010000"), ("9", "10000")] {
            let out = retention(&h, "sent", days, limit);
            succeeds("decimal", &out);
            assert_eq!(out.stdout.matches("(9, 10000);").count(), 2);
        }
        for (days, limit) in [
            ("9", "020000"),
            ("9", "10001"),
            ("0", "1"),
            ("9", "000"),
            ("2147483648", "1"),
            ("9", "18446744073709551617"),
        ] {
            let out = retention(&h, "sent", days, limit);
            assert_eq!((out.exit_code, out.stdout.as_str()), (2, ""), "{out}");
        }
    }

    #[test]
    fn retention_rejects_an_unknown_status() {
        let out = retention(&Harness::new(), "pending", "90", "1000");
        assert_eq!((out.exit_code, out.stdout.as_str()), (2, ""), "{out}");
    }

    fn requeue(h: &Harness, count: &str) -> Output {
        h.bash(
            &Cmd::new(
                r#"psql() { printf '%s\n' "$REQUEUED"; }
export -f psql
"$SCRIPTTEST_ROOT/scripts/runtime/alarm-dispatch-outbox-requeue.sh" 7 operator reason force_duplicate_risk_ack=true"#,
            )
            .env("DATABASE_URL", "stub")
            .env("REQUEUED", count),
        )
    }

    #[test]
    fn requeue_fails_when_no_delivery_was_requeued() {
        let h = Harness::new();
        let refused = requeue(&h, "0");
        assert_eq!(
            (refused.exit_code, refused.stdout.as_str()),
            (1, "requeued_rows=0\n"),
            "{refused}"
        );
        assert!(refused.stderr.contains("send unit"), "{refused}");
        let done = requeue(&h, "2");
        succeeds("requeue", &done);
        assert_eq!(done.stdout, "requeued_rows=2\n");
    }
}
