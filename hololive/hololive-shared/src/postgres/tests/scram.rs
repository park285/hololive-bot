use std::time::{SystemTime, UNIX_EPOCH};

use tokio_postgres::NoTls;

use super::support;
use crate::postgres::{
    ConfigError, Error, Password, Pool, Querier, SqlState, Statement, scram_verifier,
};

#[test]
fn verifier_has_postgres_layout_and_fresh_salt() {
    let first = scram_verifier("correct horse battery staple").expect("ascii password");
    let second = scram_verifier("correct horse battery staple").expect("ascii password");
    assert_ne!(first, second);
    let (head, keys) = first
        .split_once('$')
        .and_then(|(_, rest)| rest.split_once('$'))
        .expect("layout");
    let (iterations, salt) = head.split_once(':').expect("salt");
    assert_eq!(iterations, "4096");
    assert_eq!(salt.len(), 24);
    let (stored, server) = keys.split_once(':').expect("keys");
    assert_eq!((stored.len(), server.len()), (44, 44));
    assert!(first.starts_with("SCRAM-SHA-256$4096:"));
}

#[test]
fn verifier_rejects_passwords_clients_may_normalize_differently() {
    for password in [
        "",
        "a\0b",
        "pässword",
        "full\u{ff21}width",
        "nbsp\u{a0}space",
    ] {
        assert_eq!(
            scram_verifier(password),
            Err(ConfigError::PasswordIncompatible)
        );
    }
    assert!(scram_verifier("tab\tand\u{1}control").is_ok());
}

async fn admin() -> tokio_postgres::Client {
    let url = std::env::var("HOLOLIVE_TEST_POSTGRES_URL").expect("test database url");
    let (admin, connection) = tokio_postgres::connect(&url, NoTls)
        .await
        .expect("admin connection");
    tokio::spawn(connection);
    admin
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_authenticates_a_role_created_from_the_verifier() {
    let server = support::server();
    let admin = admin().await;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let role = format!("scram_probe_{nanos}");
    let password = "Rust-verifier probe 2026!";
    let verifier = scram_verifier(password).expect("verifier");
    admin
        .batch_execute(&format!("CREATE ROLE {role} LOGIN PASSWORD '{verifier}'"))
        .await
        .expect("create role");
    let stored: String = admin
        .query_one(
            "SELECT rolpassword FROM pg_authid WHERE rolname = $1",
            &[&role],
        )
        .await
        .expect("stored verifier")
        .get(0);
    assert_eq!(stored, verifier);
    let mut config = server.config();
    config.user.clone_from(&role);
    config.password = Some(Password::new(password));
    let pool = Pool::open(&config, &support::options())
        .await
        .expect("login with verifier");
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(&Statement::asset("SELECT current_user::text"), &[])
        .await
        .expect("whoami");
    assert_eq!(row.get::<_, String>(0), role);
    drop(lease);
    pool.close();
    config.password = Some(Password::new("wrong password"));
    let rejected = Pool::open(&config, &support::options())
        .await
        .expect_err("wrong password");
    assert!(matches!(&rejected, Error::Connect(_)));
    assert_eq!(rejected.code(), Some(&SqlState::INVALID_PASSWORD));
    assert!(!rejected.to_string().contains("wrong password"));
    admin
        .batch_execute(&format!("DROP ROLE {role}"))
        .await
        .expect("drop role");
}
