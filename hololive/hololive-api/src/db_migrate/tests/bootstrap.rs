use hololive_shared::secret::Secret;

use super::env;
use crate::db_migrate::bootstrap::{BootstrapError, LOGIN_ROLES, admin_password, credentials};

fn passwords() -> Vec<(&'static str, String)> {
    LOGIN_ROLES
        .iter()
        .map(|role| (role.env, format!("{}-fixture", role.user)))
        .collect()
}

fn with(overrides: &[(&'static str, &str)]) -> Result<usize, BootstrapError> {
    let mut vars: Vec<(&str, String)> = passwords();
    for (key, value) in overrides {
        vars.retain(|(existing, _)| existing != key);
        vars.push((key, (*value).to_owned()));
    }
    let pairs: Vec<(&str, &str)> = vars
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    credentials(&env(&pairs), "admin-fixture").map(|credentials| credentials.len())
}

#[test]
fn every_login_role_needs_a_distinct_compatible_password() {
    assert_eq!(with(&[]).ok(), Some(6));
    let cases = [
        (
            "HOLOLIVE_COLLECTOR_C_PASSWORD",
            "",
            "HOLOLIVE_COLLECTOR_C_PASSWORD is required for login role bootstrap",
        ),
        (
            "HOLOLIVE_ALARM_WORKER_PASSWORD",
            " ",
            "HOLOLIVE_ALARM_WORKER_PASSWORD is required for login role bootstrap",
        ),
        (
            "HOLOLIVE_ALARM_WORKER_PASSWORD",
            "hololive_runtime-fixture",
            "HOLOLIVE_ALARM_WORKER_PASSWORD and HOLOLIVE_DB_PASSWORD must be distinct",
        ),
        (
            "HOLOLIVE_COLLECTOR_A_PASSWORD",
            "admin-fixture",
            "POSTGRES_ADMIN_PASSWORD and HOLOLIVE_COLLECTOR_A_PASSWORD must be distinct",
        ),
    ];
    for (key, value, message) in cases {
        let error = with(&[(key, value)]).expect_err(key);
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn incompatible_passwords_are_rejected_without_echoing_them() {
    for password in [
        "fixture-\u{ff26}",
        "fixture\u{a0}space",
        "fixture-soft\u{ad}hyphen",
        "fixture\0nul",
    ] {
        let error = with(&[("HOLOLIVE_DB_PASSWORD", password)]).expect_err(password);
        let message = error.to_string();
        assert!(
            message.starts_with("HOLOLIVE_DB_PASSWORD is not a compatible PostgreSQL password"),
            "{message}"
        );
        assert!(!message.contains(password));
    }
}

#[test]
fn a_blank_admin_password_skips_the_bootstrap() {
    assert_eq!(
        admin_password(&env(&[("POSTGRES_ADMIN_PASSWORD", "  ")])).ok(),
        Some(None)
    );
    assert_eq!(
        admin_password(&env(&[("POSTGRES_ADMIN_PASSWORD", " kept ")])).ok(),
        Some(Some(Secret::new(" kept ")))
    );
}
