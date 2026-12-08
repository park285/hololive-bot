use std::time::{SystemTime, UNIX_EPOCH};

use tokio_postgres::NoTls;

use super::support;
use crate::postgres::{
    ConfigError, Error, Pool, Querier, SqlState, Statement, StoredVerifierError, scram_equivalent,
    scram_verifier, scram_verifier_matches,
};
use crate::secret::Secret;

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
    let (admin, connection) = tokio_postgres::connect(crate::testdb::url(), NoTls)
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
    config.password = Some(Secret::new(password));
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
    config.password = Some(Secret::new("wrong password"));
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

#[test]
fn equivalent_passwords_follow_saslprep() {
    assert!(scram_equivalent(
        "isolated equivalent",
        "isolated\u{a0}equivalent"
    ));
    assert!(scram_equivalent("same", "same"));
    assert!(!scram_equivalent("same", "Same"));
    assert!(scram_equivalent("ctl\u{7}raw", "ctl\u{7}raw"));
}

#[test]
fn stored_verifiers_reject_malformed_or_unbounded_input() {
    let verifier = scram_verifier("fixture authentication phrase").expect("verifier");
    assert_eq!(
        scram_verifier_matches("fixture authentication phrase", &verifier),
        Ok(true)
    );
    assert_eq!(scram_verifier_matches("other phrase", &verifier), Ok(false));
    assert_eq!(scram_verifier_matches("x", "md5abcdef"), Ok(false));
    assert_eq!(scram_verifier_matches("x", ""), Ok(false));
    let cut = verifier.rfind(':').expect("server key separator");
    let tampered = [&verifier[..=cut], &"A".repeat(43), "="].concat();
    assert_eq!(
        scram_verifier_matches("fixture authentication phrase", &tampered),
        Ok(false)
    );
    let raised = verifier.replacen("$4096:", "$100001:", 1);
    assert_eq!(
        scram_verifier_matches("fixture authentication phrase", &raised),
        Ok(false)
    );
    let excessive = verifier.replacen("$4096:", "$10000001:", 1);
    assert_eq!(
        scram_verifier_matches("fixture authentication phrase", &excessive),
        Err(StoredVerifierError::Iterations)
    );
}

#[test]
fn stored_verifier_fields_are_validated() {
    let verifier = scram_verifier("fixture authentication phrase").expect("verifier");
    let cases = [
        (
            "SCRAM-SHA-256$4096:c2FsdA==",
            StoredVerifierError::Malformed,
        ),
        ("SCRAM-SHA-256$4096$a:b", StoredVerifierError::Malformed),
        (
            "SCRAM-SHA-256$0:c2FsdA==$a:b",
            StoredVerifierError::Iterations,
        ),
        (
            "SCRAM-SHA-256$-1:c2FsdA==$a:b",
            StoredVerifierError::Iterations,
        ),
        ("SCRAM-SHA-256$4096:$a:b", StoredVerifierError::Salt),
        ("SCRAM-SHA-256$4096:!!$a:b", StoredVerifierError::Salt),
        (
            "SCRAM-SHA-256$4096:c2Fs\ndA==$a:b",
            StoredVerifierError::Salt,
        ),
        ("SCRAM-SHA-256$4096:QR==$a:b", StoredVerifierError::Salt),
        ("SCRAM-SHA-256$4096:c2FsdA$a:b", StoredVerifierError::Salt),
        (
            "SCRAM-SHA-256$4096:c2FsdA==$c2hvcnQ=:b",
            StoredVerifierError::StoredKey,
        ),
    ];
    for (verifier, expected) in cases {
        assert_eq!(
            scram_verifier_matches("x", verifier),
            Err(expected),
            "{verifier}"
        );
    }
    let stored_end = verifier.rfind(':').expect("stored key end");
    let short_server = [&verifier[..=stored_end], "c2hvcnQ="].concat();
    assert_eq!(
        scram_verifier_matches("x", &short_server),
        Err(StoredVerifierError::ServerKey)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stored_verifiers_match_server_generated_ones() {
    let admin = admin().await;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let role = format!("scram_match_{nanos}");
    let password = "server generated phrase";
    admin
        .batch_execute(&format!(
            "SET scram_iterations = 5003; SET password_encryption = 'scram-sha-256'; CREATE ROLE {role} PASSWORD '{password}'"
        ))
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
    admin
        .batch_execute(&format!("DROP ROLE {role}"))
        .await
        .expect("drop role");
    assert!(stored.starts_with("SCRAM-SHA-256$5003:"), "{stored}");
    assert_eq!(scram_verifier_matches(password, &stored), Ok(true));
    assert_eq!(
        scram_verifier_matches("server generated phrasE", &stored),
        Ok(false)
    );
}

#[test]
fn stored_iterations_are_plain_digits_within_the_client_bound() {
    let verifier = scram_verifier("fixture authentication phrase").expect("verifier");
    for iterations in ["+4096", "100001", "04096 ", " 4096"] {
        let changed = verifier.replacen("$4096:", &["$", iterations, ":"].concat(), 1);
        assert_eq!(
            scram_verifier_matches("fixture authentication phrase", &changed),
            Err(StoredVerifierError::Iterations),
            "{iterations}"
        );
    }
}
