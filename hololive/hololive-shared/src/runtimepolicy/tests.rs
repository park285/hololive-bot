use std::time::Duration;

use super::{
    SslModeError, join_worker_profile_problems, positive_value_problems,
    postgres_collector_role_user, require_notification_role_env,
    validate_no_notification_egress_ownership, validate_official_schedule_base_url,
    validate_official_schedule_timeout, validate_postgres_ssl_mode,
};

fn message<T>(result: Result<T, impl std::fmt::Display>) -> String {
    result.err().map_or_default(|error| error.to_string())
}

#[test]
fn collector_instances_map_to_their_database_roles() {
    for (instance, role) in [
        ("collector-a", "hololive_collector_a"),
        ("collector-b", "hololive_collector_b"),
        ("collector-c", "hololive_collector_c"),
        ("collector-d", "hololive_collector_d"),
    ] {
        assert_eq!(postgres_collector_role_user(instance), Some(role));
    }
    assert_eq!(postgres_collector_role_user("collector-e"), None);
}

#[test]
fn ssl_modes_follow_the_runtime_policy() {
    for mode in [
        "disable",
        "allow",
        "prefer",
        "require",
        "verify-ca",
        "verify-full",
    ] {
        assert_eq!(validate_postgres_ssl_mode("development", mode, ""), Ok(()));
    }
    assert_eq!(
        validate_postgres_ssl_mode(" Production ", " VERIFY-FULL ", ""),
        Ok(())
    );
    assert_eq!(
        validate_postgres_ssl_mode("production", " ", ""),
        Err(SslModeError::Required)
    );
    assert_eq!(
        validate_postgres_ssl_mode("development", "invalid", "").map_err(|error| error.to_string()),
        Err("invalid POSTGRES_SSLMODE: invalid".to_owned())
    );
    assert_eq!(
        validate_postgres_ssl_mode("production", "require", "").map_err(|error| error.to_string()),
        Err("POSTGRES_SSLMODE=require is not allowed in production; use verify-full with POSTGRES_SSLROOTCERT".to_owned())
    );
}

#[test]
fn production_unix_sockets_may_disable_tls() {
    assert_eq!(
        validate_postgres_ssl_mode("production", "disable", "/run/postgresql"),
        Ok(())
    );
    assert_eq!(
        validate_postgres_ssl_mode("production", "require", "/run/postgresql"),
        Err(SslModeError::Insecure("require".to_owned()))
    );
}

#[test]
fn notification_roles_reserve_egress_for_the_alarm_worker() {
    assert!(validate_no_notification_egress_ownership("collector", "", "").is_ok());
    assert!(validate_no_notification_egress_ownership("collector", "OFF", "off").is_ok());
    assert_eq!(
        message(validate_no_notification_egress_ownership(
            "collector",
            "sideways",
            ""
        )),
        "unsupported NOTIFICATION_EGRESS_ROLE=sideways"
    );
    assert_eq!(
        message(validate_no_notification_egress_ownership(
            "collector",
            "Owner",
            ""
        )),
        "collector must not own proactive notification egress; NOTIFICATION_EGRESS_ROLE=owner is reserved for alarm-worker"
    );
    assert_eq!(
        message(validate_no_notification_egress_ownership(
            "collector",
            "",
            "worker"
        )),
        "collector must not run the alarm scheduler role; NOTIFICATION_SCHEDULER_ROLE=worker is reserved for alarm-worker"
    );
    assert_eq!(
        message(require_notification_role_env(
            "collector",
            "NOTIFICATION_EGRESS_ROLE",
            "",
            &["off"]
        )),
        "collector production requires NOTIFICATION_EGRESS_ROLE=off"
    );
}

#[test]
fn official_schedule_base_url_must_be_a_bare_https_origin() {
    for accepted in [
        "https://schedule.hololive.tv",
        " HTTPS://schedule.example/ ",
    ] {
        assert!(
            validate_official_schedule_base_url(accepted).is_ok(),
            "{accepted}"
        );
    }
    for (rejected, text) in [
        ("http://schedule.example", "must be an HTTPS origin"),
        ("", "must be an HTTPS origin"),
        ("https:schedule.example", "must be an HTTPS origin"),
        (
            "https://user@schedule.example",
            "must not contain userinfo or path",
        ),
        (
            "https://schedule.example/api",
            "must not contain userinfo or path",
        ),
        (
            "https://schedule.example?mode=invalid",
            "must not contain query or fragment",
        ),
        (
            "https://schedule.example#",
            "must not contain query or fragment",
        ),
    ] {
        assert_eq!(
            message(validate_official_schedule_base_url(rejected)),
            format!("OFFICIAL_SCHEDULE_BASE_URL {text}"),
            "{rejected}"
        );
    }
}

#[test]
fn provider_timeouts_must_be_positive() {
    assert_eq!(
        validate_official_schedule_timeout(time::Duration::seconds(7)).ok(),
        Some(Duration::from_secs(7))
    );
    for invalid in [time::Duration::ZERO, time::Duration::seconds(-1)] {
        assert_eq!(
            message(validate_official_schedule_timeout(invalid)),
            "OFFICIAL_SCHEDULE_TIMEOUT_SECONDS must be positive"
        );
    }
}

#[test]
fn worker_profile_problems_are_sorted_and_joined() {
    let problems = positive_value_problems(&[
        ("collection.retry_min_ms", 0),
        ("collection.lease_ttl_ms", 2_592_000_001),
        ("collection.db_timeout_ms", 2_592_000_000),
    ]);
    assert_eq!(
        message(join_worker_profile_problems("collector", problems)),
        "validate Hololive collector worker profile: collection.lease_ttl_ms must be in 1..2592000000; collection.retry_min_ms must be in 1..2592000000"
    );
    assert!(join_worker_profile_problems("collector", Vec::new()).is_ok());
    assert_eq!(
        SslModeError::Required.to_string(),
        "POSTGRES_SSLMODE is required"
    );
}
