use std::sync::Arc;

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hololive_api_shared::gemini::adc::{ServiceAccount, TokenSource};
use serde_json::json;

use super::super::vertex::Vertex;
use super::server::{Reply, Seen};

pub const TOKEN_PATH: &str = "/token";
pub const ACCESS_TOKEN: &str = "vertex-token";

pub fn http() -> reqwest::Client {
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .build()
        .expect("http client")
}

pub fn token_reply(seen: &Seen) -> Option<Reply> {
    (seen.path() == TOKEN_PATH).then(|| {
        Reply::json(
            200,
            json!({"access_token": ACCESS_TOKEN, "token_type": "Bearer", "expires_in": 3600})
                .to_string(),
        )
    })
}

pub fn tokens(base_url: &str) -> Arc<TokenSource> {
    let key = KeyPair::generate(KeySize::Rsa2048).expect("generate");
    let der: Pkcs8V1Der<'static> = key.as_der().expect("pkcs8");
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    let account = json!({
        "type": "service_account",
        "project_id": "test-project",
        "private_key_id": "kid-1",
        "private_key": pem,
        "client_email": "bot@test-project.iam.gserviceaccount.com",
        "token_uri": format!("{base_url}{TOKEN_PATH}"),
    });
    let account = ServiceAccount::from_json(account.to_string().as_bytes()).expect("account");
    Arc::new(TokenSource::with_client(account, http()))
}

pub fn vertex(base_url: &str) -> Vertex {
    Vertex::new(
        http(),
        tokens(base_url),
        ("test-project", "global"),
        base_url,
    )
}
