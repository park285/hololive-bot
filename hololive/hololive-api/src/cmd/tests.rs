use envutil::Env;
use hololive_shared::failure::Failure;

use super::{Invocation, config_check, load_and_preflight, run};

#[test]
fn config_check_reports_valid_and_failure_to_stderr() {
    let args = vec!["--check-config".to_owned()];
    let mut ok_err = Vec::new();
    assert_eq!(config_check(&args, &mut ok_err, || Ok(())), Some(0));
    assert_eq!(
        String::from_utf8(ok_err).expect("utf8"),
        "hololive-api config valid\n"
    );

    let mut fail_err = Vec::new();
    assert_eq!(
        config_check(&args, &mut fail_err, || Err(Failure::new("bad cfg"))),
        Some(1)
    );
    let rendered = String::from_utf8(fail_err).expect("utf8");
    assert!(rendered.contains("Failed to load hololive-api config: bad cfg"));
}

#[test]
fn run_handles_worker_profile_and_config_flags_without_starting_tokio() {
    let env = Env::from_pairs::<&str, &str>([]);
    let profile_args = vec!["--check-worker-profile".to_owned()];
    let mut profile_err = Vec::new();
    let code = run(
        &Invocation {
            args: &profile_args,
            env: &env,
        },
        &mut profile_err,
    );
    assert_eq!(code, 1);
    assert!(
        String::from_utf8(profile_err)
            .expect("utf8")
            .contains("Failed to load hololive-api worker profile:")
    );

    let config_args = vec!["--check-config".to_owned()];
    let mut config_err = Vec::new();
    let cfg_code = run(
        &Invocation {
            args: &config_args,
            env: &env,
        },
        &mut config_err,
    );
    assert_eq!(cfg_code, 1);
    assert!(
        String::from_utf8(config_err)
            .expect("utf8")
            .contains("Failed to load hololive-api config:")
    );

    assert!(load_and_preflight(&env).is_err());
}

#[test]
fn run_rejects_unrecognized_arguments_with_usage_before_starting_runtime() {
    let env = Env::from_pairs::<&str, &str>([]);
    for args in [
        vec!["--unknown".to_owned()],
        vec!["--check-config".to_owned(), "extra".to_owned()],
        vec!["--check-worker-profile".to_owned(), "extra".to_owned()],
    ] {
        let mut stderr = Vec::new();
        let code = run(
            &Invocation {
                args: &args,
                env: &env,
            },
            &mut stderr,
        );
        assert_eq!(code, 2, "{args:?}");
        assert!(
            String::from_utf8(stderr)
                .expect("utf8")
                .starts_with("usage: hololive-api ")
        );
    }
}
