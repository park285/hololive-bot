use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, succeeds};

const COLLECTOR_WRAPPER: &str = "scripts/deploy/lib/ap-host-native-collector-wrapper.sh";

fn run_wrapper(h: &Harness, target: &Path, env: &[&str]) -> Output {
    h.bash(
        &Cmd::new(r#"exec env -i PATH="$PATH" "$@" "$SCRIPTTEST_ROOT/$WRAPPER" "$TARGET""#)
            .args(env)
            .env("WRAPPER", COLLECTOR_WRAPPER)
            .env("TARGET", target),
    )
}

fn credential_probe(h: &Harness) -> PathBuf {
    let probe = h.temp_dir().join("credential-probe");
    executable(
        &probe,
        concat!(
            r#"printf '%s|%s|%s\n' "${POSTGRES_USER-}" "${POSTGRES_DB-}" "${POSTGRES_PASSWORD-}""#,
            "\n"
        ),
    );
    probe
}

#[test]
fn collector_wrapper_resolves_the_collector_role_credential() {
    let h = Harness::new();
    let probe = credential_probe(&h);
    for (name, env, want) in [
        (
            "default role",
            &[
                "HOLOLIVE_COLLECTOR_A_PASSWORD=collector",
                "HOLOLIVE_DB_PASSWORD=runtime",
                "DB_PASSWORD=legacy",
            ][..],
            "hololive_collector_a|hololive|collector",
        ),
        (
            "explicit role",
            &[
                "POSTGRES_USER=hololive_collector_a",
                "HOLOLIVE_COLLECTOR_A_PASSWORD=collector",
                "HOLOLIVE_DB_PASSWORD=runtime",
            ][..],
            "hololive_collector_a|hololive|collector",
        ),
        (
            "explicit password wins",
            &[
                "POSTGRES_USER=hololive_collector_a",
                "POSTGRES_PASSWORD=explicit",
                "HOLOLIVE_COLLECTOR_A_PASSWORD=collector",
                "HOLOLIVE_DB_PASSWORD=runtime",
            ][..],
            "hololive_collector_a|hololive|explicit",
        ),
    ] {
        let r = run_wrapper(&h, &probe, env);
        succeeds(name, &r);
        assert_eq!(r.stdout.trim(), want, "{name}: credential");
    }
}

#[test]
fn collector_wrapper_rejects_unresolved_credentials() {
    let h = Harness::new();
    let probe = credential_probe(&h);
    for (name, env) in [
        (
            "noncanonical role",
            &[
                "POSTGRES_USER=custom_scraper",
                "POSTGRES_PASSWORD=explicit",
                "HOLOLIVE_COLLECTOR_A_PASSWORD=collector",
            ][..],
        ),
        (
            "admin password is not a role",
            &["POSTGRES_USER=other", "DB_PASSWORD=legacy"][..],
        ),
        (
            "no runtime credential borrow",
            &[
                "POSTGRES_USER=hololive_scraper",
                "HOLOLIVE_DB_PASSWORD=runtime",
                "DB_PASSWORD=legacy",
            ][..],
        ),
        (
            "missing collector password",
            &["POSTGRES_USER=hololive_collector_a"][..],
        ),
    ] {
        fails(name, &run_wrapper(&h, &probe, env));
    }
}

#[test]
fn collector_wrapper_preserves_the_target_exit_status() {
    let h = Harness::new();
    let target = h.temp_dir().join("credential-failure");
    executable(&target, "exit 23\n");
    let r = run_wrapper(&h, &target, &["HOLOLIVE_COLLECTOR_A_PASSWORD=collector"]);
    assert_eq!(r.exit_code, 23, "wrapper exit = {r}, want 23");
}
