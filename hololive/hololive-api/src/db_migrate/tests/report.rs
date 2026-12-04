use crate::db_migrate::{ArgsError, Error, USAGE, report};

fn rendered(outcome: &Result<(), Error>) -> (u8, String) {
    let mut stderr = Vec::new();
    let code = report(outcome, &mut stderr);
    (code, String::from_utf8(stderr).expect("utf-8"))
}

#[test]
fn exit_codes_follow_the_go_flag_package() {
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
