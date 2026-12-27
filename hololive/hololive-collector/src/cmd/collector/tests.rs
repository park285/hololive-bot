mod build;
mod endpoint;

use std::time::Duration;

use envutil::Env;

use super::{CHECK_DATABASE_ENDPOINT_FLAG, Invocation, Startup, log_file_name, run};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

fn env(vars: &[(&str, &str)]) -> Env {
    Env::from_pairs(vars.iter().copied())
}

fn invoke(args: &[String], env: &Env, env_names: &[String]) -> (u8, String, String) {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let invocation = Invocation {
        args,
        env,
        env_names,
    };
    let code = run(&invocation, &mut stdout, &mut stderr);
    (
        code,
        String::from_utf8(stdout).expect("utf-8 stdout"),
        String::from_utf8(stderr).expect("utf-8 stderr"),
    )
}

#[test]
fn startup_defaults_to_thirty_seconds_without_waiting() {
    assert_eq!(
        Startup::parse(&[]),
        Some(Startup {
            timeout: Duration::from_secs(30),
            wait_for_database: false,
        })
    );
}

#[test]
fn startup_accepts_go_flag_forms() {
    assert_eq!(
        Startup::parse(&args(&["--startup-timeout=45s", "-wait-for-database"])),
        Some(Startup {
            timeout: Duration::from_secs(45),
            wait_for_database: true,
        })
    );
    assert_eq!(
        Startup::parse(&args(&[
            "-startup-timeout",
            "1m30s",
            "--wait-for-database=false"
        ])),
        Some(Startup {
            timeout: Duration::from_secs(90),
            wait_for_database: false,
        })
    );
}

#[test]
fn startup_rejects_non_positive_oversized_and_malformed_input() {
    let invalid: [&[&str]; 10] = [
        &["--startup-timeout=0s"],
        &["--startup-timeout=-1s"],
        &["--startup-timeout=90.001s"],
        &["--startup-timeout=soon"],
        &["--startup-timeout"],
        &["--wait-for-database=maybe"],
        &["--unknown"],
        &["-h"],
        &["extra"],
        &["--wait-for-database", "extra"],
    ];
    for case in invalid {
        assert_eq!(Startup::parse(&args(case)), None, "{case:?}");
    }
}

#[test]
fn log_file_name_defaults_and_rejects_paths() {
    assert_eq!(log_file_name(&env(&[])).expect("default"), "collector.log");
    assert_eq!(
        log_file_name(&env(&[("COLLECTOR_LOG_FILE_NAME", "collector-b.log")])).expect("explicit"),
        "collector-b.log"
    );
    for name in [
        "../collector.log",
        "logs/collector.log",
        r"logs\collector.log",
    ] {
        let error =
            log_file_name(&env(&[("COLLECTOR_LOG_FILE_NAME", name)])).expect_err("path separator");
        assert_eq!(
            error.to_string(),
            "COLLECTOR_LOG_FILE_NAME must be a file name without path separators"
        );
    }
}

#[test]
fn invalid_startup_flags_exit_two_with_usage() {
    for case in [
        args(&["--bogus"]),
        args(&[CHECK_DATABASE_ENDPOINT_FLAG, "--wait-for-database"]),
    ] {
        assert_eq!(
            invoke(&case, &env(&[]), &[]),
            (
                2,
                String::new(),
                "usage: hololive-collector [-startup-timeout=<duration, at most 90s>] [-wait-for-database]\n"
                    .to_owned()
            )
        );
    }
}

#[test]
fn worker_profile_check_reports_load_failures() {
    let (code, stdout, stderr) = invoke(&args(&["--check-worker-profile"]), &env(&[]), &[]);
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with(
            "Failed to load collector worker profile: load collector runtime config: "
        ),
        "{stderr}"
    );
}

#[test]
fn endpoint_check_rejects_libpq_overrides_without_disclosure() {
    const MARKER: &str = "test-only-sensitive-value";
    let vars = env(&[("PGSERVICEFILE", MARKER), ("POSTGRES_PASSWORD", MARKER)]);
    let names = args(&["PATH", "PGSERVICEFILE", "POSTGRES_PASSWORD"]);
    let (code, stdout, stderr) = invoke(&args(&[CHECK_DATABASE_ENDPOINT_FLAG]), &vars, &names);
    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (
            1,
            "",
            "collector database endpoint check failed: unexpected libpq environment\n"
        )
    );
}
