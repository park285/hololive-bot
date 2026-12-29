use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use envutil::{ReadError, SecretProblem};
use serde_json::{Value, json};

use super::{AdcError, SCOPE, ServiceAccount, Settings, TokenSource};
use crate::gemini::fixture::{Reply, serve};

fn http() -> reqwest::Client {
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .build()
        .expect("http client")
}

struct Fixture {
    json: Vec<u8>,
    public: Vec<u8>,
}

fn fixture(token_uri: &str) -> Fixture {
    let key = KeyPair::generate(KeySize::Rsa2048).expect("generate");
    let der: Pkcs8V1Der<'static> = key.as_der().expect("pkcs8");
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    let json = json!({
        "type": "service_account",
        "project_id": "p",
        "private_key_id": "kid-1",
        "private_key": pem,
        "client_email": "bot@p.iam.gserviceaccount.com",
        "token_uri": token_uri,
    });
    Fixture {
        json: serde_json::to_vec(&json).expect("json"),
        public: key.public_key().as_ref().to_vec(),
    }
}

fn decode(part: &str) -> Value {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).expect("base64url")).expect("json")
}

fn assertion(body: &[u8]) -> String {
    let body = std::str::from_utf8(body).expect("utf-8");
    let rest = body
        .strip_prefix("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=")
        .expect("form body");
    rest.to_owned()
}

fn token(expires_in: u64, access: &str) -> Reply {
    Reply::json(
        200,
        json!({"access_token": access, "token_type": "Bearer", "expires_in": expires_in})
            .to_string(),
    )
}

#[tokio::test]
async fn the_assertion_is_an_rs256_jwt_signed_by_the_service_account() {
    let server = serve(vec![token(3600, "t1")]).await;
    let uri = format!("{}/token", server.url);
    let fx = fixture(&uri);
    let source = TokenSource::with_client(
        ServiceAccount::from_json(&fx.json).expect("account"),
        http(),
    );
    let authorization = source
        .token()
        .await
        .expect("token")
        .authorization()
        .expect("header");
    assert_eq!(authorization, "Bearer t1");
    assert!(authorization.is_sensitive());

    let seen = server.seen();
    assert_eq!(
        (seen[0].method.as_str(), seen[0].path.as_str()),
        ("POST", "/token")
    );
    assert_eq!(
        seen[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let jwt = assertion(&seen[0].body);
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(
        decode(parts[0]),
        json!({"alg": "RS256", "typ": "JWT", "kid": "kid-1"})
    );
    let claims = decode(parts[1]);
    assert_eq!(claims["iss"], "bot@p.iam.gserviceaccount.com");
    assert_eq!(
        (claims["scope"].as_str(), claims["aud"].as_str()),
        (Some(SCOPE), Some(uri.as_str()))
    );
    let (iat, exp) = (
        claims["iat"].as_u64().expect("iat"),
        claims["exp"].as_u64().expect("exp"),
    );
    assert_eq!(exp - iat, 3600);
    let signed = format!("{}.{}", parts[0], parts[1]);
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).expect("signature");
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &fx.public)
        .verify(signed.as_bytes(), &signature)
        .expect("signature verifies");
}

#[tokio::test]
async fn tokens_are_cached_until_shortly_before_expiry() {
    let server = serve(vec![token(3600, "t1"), token(3600, "t2")]).await;
    let fx = fixture(&format!("{}/token", server.url));
    let account = ServiceAccount::from_json(&fx.json).expect("account");
    let source = TokenSource::with_client(account, http());
    assert_eq!(source.token().await.expect("first").secret(), "t1");
    assert_eq!(source.token().await.expect("cached").secret(), "t1");
    assert_eq!(server.seen().len(), 1);

    let server = serve(vec![token(225, "s1"), token(225, "s2")]).await;
    let fx = fixture(&format!("{}/token", server.url));
    let account = ServiceAccount::from_json(&fx.json).expect("account");
    let source = TokenSource::with_client(account, http());
    assert_eq!(source.token().await.expect("first").secret(), "s1");
    assert_eq!(source.token().await.expect("refreshed").secret(), "s2");
    assert_eq!(server.seen().len(), 2);
}

#[tokio::test]
async fn token_endpoint_failures_are_reported_without_the_token() {
    let server = serve(vec![
        Reply::json(400, r#"{"error":"invalid_grant"}"#),
        Reply::json(200, r#"{"access_token":"","expires_in":3600}"#),
        Reply::json(200, r#"{"access_token":"t","expires_in":0}"#),
    ])
    .await;
    let fx = fixture(&format!("{}/token", server.url));
    let account = ServiceAccount::from_json(&fx.json).expect("account");
    let source = TokenSource::with_client(account, http());
    assert!(matches!(source.token().await, Err(AdcError::Status(400))));
    assert!(matches!(
        source.token().await,
        Err(AdcError::InvalidResponse)
    ));
    assert!(matches!(
        source.token().await,
        Err(AdcError::InvalidResponse)
    ));
    assert!(!format!("{source:?}").contains("PRIVATE"));
}

#[test]
fn only_service_account_credentials_are_accepted() {
    for kind in [
        "authorized_user",
        "external_account",
        "impersonated_service_account",
    ] {
        let raw = json!({"type": kind, "client_id": "c"}).to_string();
        let error = ServiceAccount::from_json(raw.as_bytes()).expect_err(kind);
        assert!(matches!(&error, AdcError::UnsupportedCredential(found) if found == kind));
    }
}

#[test]
fn incomplete_service_accounts_are_rejected() {
    let missing_type = ServiceAccount::from_json(br#"{"client_email":"x"}"#).expect_err("type");
    assert!(matches!(missing_type, AdcError::MissingField("type")));
    let bad_key = json!({"type": "service_account", "client_email": "x", "private_key": "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"});
    let error = ServiceAccount::from_json(bad_key.to_string().as_bytes()).expect_err("key");
    assert!(matches!(error, AdcError::InvalidKey));
    assert!(matches!(
        ServiceAccount::from_json(b"{"),
        Err(AdcError::Parse)
    ));
}

#[test]
fn the_default_token_uri_is_google_oauth() {
    let fx = fixture("");
    let account = ServiceAccount::from_json(&fx.json).expect("account");
    assert_eq!(account.token_uri(), "https://oauth2.googleapis.com/token");
}

#[test]
fn settings_require_google_application_credentials() {
    let env = envutil::Env::from_pairs([(
        "GOOGLE_APPLICATION_CREDENTIALS",
        "/run/hololive-bot/vertex/adc.json",
    )]);
    let settings = Settings::from_env(&env).expect("settings");
    assert_eq!(
        settings.credentials_file,
        std::path::Path::new("/run/hololive-bot/vertex/adc.json")
    );
    for vars in [vec![], vec![("GOOGLE_APPLICATION_CREDENTIALS", " ")]] {
        let error = Settings::from_env(&envutil::Env::from_pairs(vars)).expect_err("required");
        assert_eq!(
            error.to_string(),
            "GOOGLE_APPLICATION_CREDENTIALS is required"
        );
    }
}

#[tokio::test]
async fn oversized_token_responses_and_non_regular_credential_paths_are_rejected() {
    let body = format!(
        r#"{{"access_token":"{}","expires_in":3600}}"#,
        "t".repeat(65 << 10)
    );
    let server = serve(vec![Reply::json(200, body)]).await;
    let fx = fixture(&format!("{}/token", server.url));
    let account = ServiceAccount::from_json(&fx.json).expect("account");
    let source = TokenSource::with_client(account, http());
    assert!(matches!(
        source.token().await,
        Err(AdcError::InvalidResponse)
    ));

    let dir = tempfile::tempdir().expect("dir");
    assert!(matches!(
        ServiceAccount::load(dir.path()),
        Err(AdcError::Read(_))
    ));
}

#[test]
fn credential_files_must_be_private_and_at_most_64_kib() {
    let fx = fixture("");
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("adc.json");
    let padded = |len: usize| {
        let mut raw = fx.json.clone();
        raw.resize(len, b' ');
        raw
    };
    std::fs::write(&path, padded(64 << 10)).expect("write");
    for mode in [0o640, 0o644] {
        std::fs::set_permissions(&path, Permissions::from_mode(mode)).expect("chmod");
        assert!(matches!(
            ServiceAccount::load(&path),
            Err(AdcError::Read(ReadError::Refused(
                SecretProblem::Permissions { .. }
            )))
        ));
    }
    std::fs::set_permissions(&path, Permissions::from_mode(0o600)).expect("chmod");
    assert!(ServiceAccount::load(&path).is_ok());
    std::fs::write(&path, padded((64 << 10) + 1)).expect("write");
    assert!(matches!(
        ServiceAccount::load(&path),
        Err(AdcError::Read(_))
    ));
}

#[tokio::test]
async fn token_response_size_limit_accepts_exact_limit_and_rejects_one_byte_over() {
    let prefix = r#"{"access_token":""#;
    let suffix = r#"","expires_in":3600}"#;
    let exact_token = "t".repeat((64 << 10) - prefix.len() - suffix.len());
    let exact_body = format!("{prefix}{exact_token}{suffix}");
    assert_eq!(exact_body.len(), 64 << 10);
    let over_body = format!("{prefix}{exact_token}x{suffix}");
    assert_eq!(over_body.len(), (64 << 10) + 1);

    let server = serve(vec![
        Reply::json(200, exact_body),
        Reply::json(200, over_body),
    ])
    .await;
    let fx = fixture(&format!("{}/token", server.url));

    let accepted = TokenSource::with_client(
        ServiceAccount::from_json(&fx.json).expect("account"),
        http(),
    );
    assert_eq!(
        accepted.token().await.expect("exact limit").secret(),
        exact_token
    );

    let rejected = TokenSource::with_client(
        ServiceAccount::from_json(&fx.json).expect("account"),
        http(),
    );
    assert!(matches!(
        rejected.token().await,
        Err(AdcError::InvalidResponse)
    ));
}

#[test]
fn production_token_source_only_posts_to_google_oauth_over_https() {
    for uri in [
        "https://127.0.0.1/token",
        "https://evil-oauth2.googleapis.com/token",
        "https://oauth2.googleapis.com.evil.example/token",
        "http://oauth2.googleapis.com/token",
        "https://user@oauth2.googleapis.com/token",
        "https://oauth2.googleapis.com:8443/token",
        "https://oauth2.googleapis.com/other",
        "https://oauth2.googleapis.com/token?x=1",
        "https://accounts.google.com/token",
        "not a url",
    ] {
        let fx = fixture(uri);
        let account = ServiceAccount::from_json(&fx.json).expect("account");
        assert!(
            matches!(TokenSource::new(account), Err(AdcError::UntrustedTokenUri)),
            "{uri}"
        );
    }
    for uri in [
        "",
        "https://oauth2.googleapis.com/token",
        "https://oauth2.googleapis.com:443/token",
        "https://accounts.google.com/o/oauth2/token",
    ] {
        let fx = fixture(uri);
        let account = ServiceAccount::from_json(&fx.json).expect("account");
        TokenSource::new(account).expect(uri);
    }
}
