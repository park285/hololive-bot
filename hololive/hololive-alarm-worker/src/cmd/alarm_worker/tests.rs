use tempfile::TempDir;

use super::{Invocation, run};
use crate::runtime::tests::env;

fn check(overrides: &[(&str, &str)]) -> (u8, String) {
    let dir = TempDir::new().expect("dir");
    let env = env(dir.path(), overrides);
    let args = vec!["--check-worker-profile".to_owned()];
    let mut stderr = Vec::new();
    let code = run(
        &Invocation {
            args: &args,
            env: &env,
        },
        &mut stderr,
    );
    (code, String::from_utf8(stderr).expect("utf-8"))
}

#[test]
fn a_valid_profile_check_exits_zero_without_starting_the_runtime() {
    assert_eq!(
        check(&[]),
        (0, "alarm-worker worker profile valid\n".to_owned())
    );
}

#[test]
fn an_invalid_profile_check_reports_the_load_failure() {
    let (code, text) = check(&[("POSTGRES_USER", "hololive_runtime")]);

    assert_eq!(code, 1);
    assert!(
        text.starts_with("Failed to load alarm-worker worker profile: load alarm worker profile: load alarm worker runtime config"),
        "{text}"
    );
}

#[test]
fn unrecognized_arguments_exit_with_usage_before_starting_the_runtime() {
    let dir = TempDir::new().expect("dir");
    let env = env(dir.path(), &[]);
    for args in [
        vec!["--unknown".to_owned()],
        vec!["--check-templates".to_owned(), "extra".to_owned()],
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
                .expect("utf-8")
                .starts_with("usage: alarm-worker ")
        );
    }
}
