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
        let ledger = path("hololive/hololive-alarm-core/src/ledger/queries");
        let alarm = read(ledger.join("claim_due.sql")).replace(
            "/* fragment:ready_predicate */",
            &read(ledger.join("delivery_ready_predicate.sql")),
        );
        let youtube = read(path(
            "hololive/hololive-alarm-youtube/src/youtube/queries/fanout_claim.sql",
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
