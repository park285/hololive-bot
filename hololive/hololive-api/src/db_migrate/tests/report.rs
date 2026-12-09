use std::future;

use envutil::Env;

use crate::db_migrate::{ArgsError, Command, Error, USAGE, report, run};

fn rendered(outcome: &Result<(), Error>) -> (u8, String) {
    let mut stderr = Vec::new();
    let code = report(outcome, &mut stderr);
    (code, String::from_utf8(stderr).expect("utf-8"))
}

async fn invoke(args: &[&str], deployment_only: bool) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let env = Env::default();
    let outcome = run(
        Command {
            args: &args,
            env: &env,
            deployment_only,
        },
        future::pending(),
        &mut Vec::new(),
    )
    .await;
    rendered(&outcome)
}

#[test]
fn report_maps_outcomes_to_expected_exit_codes() {
    assert_eq!(rendered(&Ok(())), (0, String::new()));
    assert_eq!(
        rendered(&Err(Error::Args(ArgsError::Help))),
        (0, USAGE.to_owned())
    );
    assert_eq!(
        rendered(&Err(Error::Args(ArgsError::UnknownFlag("x".to_owned())))),
        (2, ["flag provided but not defined: -x\n", USAGE].concat())
    );
    assert_eq!(
        rendered(&Err(Error::Args(ArgsError::Positional))),
        (
            1,
            "db-migrate failed: unexpected positional argument\n".to_owned()
        )
    );
    assert_eq!(
        rendered(&Err(Error::AdminPasswordRequired)),
        (
            1,
            "db-migrate failed: configure-login-roles requires POSTGRES_ADMIN_PASSWORD\n"
                .to_owned()
        )
    );
}

#[tokio::test]
async fn early_argument_and_environment_failures_report_expected_codes() {
    assert_eq!(invoke(&["--help"], false).await, (0, USAGE.to_owned()));
    assert_eq!(invoke(&["-h"], false).await, (0, USAGE.to_owned()));

    let (code, stderr) = invoke(&["--unknown"], false).await;
    assert_eq!(code, 2);
    assert!(stderr.ends_with(USAGE), "{stderr}");

    let (code, stderr) = invoke(&["--statement-timeout", "bad"], false).await;
    assert_eq!(code, 2);
    assert!(stderr.ends_with(USAGE), "{stderr}");

    assert_eq!(
        invoke(&[], true).await,
        (
            1,
            "db-migrate failed: specify --schema-only, --check, or --initialize\n".to_owned()
        )
    );
    assert_eq!(
        invoke(&["--check", "--initialize"], false).await,
        (
            1,
            "db-migrate failed: select a single migration or login-role operation\n".to_owned()
        )
    );
    assert_eq!(
        invoke(&["--check"], false).await,
        (
            1,
            "db-migrate failed: postgres conn string: PGPASSWORD (HOLOLIVE_MIGRATOR_PASSWORD) is required\n"
                .to_owned()
        )
    );
    assert_eq!(
        invoke(&["--configure-login-roles"], false).await,
        (
            1,
            "db-migrate failed: configure-login-roles requires POSTGRES_ADMIN_PASSWORD\n"
                .to_owned()
        )
    );
}
