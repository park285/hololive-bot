use hololive_scripttest::{Cmd, Harness, fails, succeeds};

const COMPOSE_SERVICES: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/compose-services.sh"
slots="$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.tsv"
"#;

#[test]
fn log_targets() {
    let h = Harness::new();
    for (name, body) in [
        (
            "hololive-api",
            r"printf '%s\n' hololive-api; compose_service_resolve_log_target hololive-api",
        ),
        (
            "hololive-alarm-worker",
            r"printf '%s\n' hololive-alarm-worker; compose_service_resolve_log_target hololive-alarm-worker",
        ),
        (
            "central collector",
            r#"slot="$(collector_slots_where host central "$slots")"
unit="$(collector_slot "$slot" collector_unit "$slots")"
printf '%s\n' "${unit%.service}"
compose_service_resolve_log_target "$(collector_slot "$slot" service "$slots")""#,
        ),
    ] {
        let out = h.bash(&Cmd::new(format!("{COMPOSE_SERVICES}{body}")));
        succeeds(name, &out);
        let lines: Vec<&str> = out.stdout.trim().lines().collect();
        assert!(
            lines.len() == 2 && lines[0] == lines[1],
            "log target {name}: got output {:?}",
            out.stdout
        );
    }
}

#[test]
fn log_target_rejects_non_central_collectors() {
    let h = Harness::new();
    for (name, body) in [
        (
            "bare collector",
            "compose_service_resolve_log_target collector",
        ),
        (
            "non-central collector",
            r#"compose_service_resolve_log_target "$(collector_slot b service "$slots")""#,
        ),
    ] {
        fails(
            name,
            &h.bash(&Cmd::new(format!("{COMPOSE_SERVICES}{body}"))),
        );
    }
}
