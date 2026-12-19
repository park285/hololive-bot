use std::sync::OnceLock;
use std::thread;

use tokio_postgres::NoTls;

pub const URL_ENV: &str = "HOLOLIVE_TEST_POSTGRES_URL";
pub const OWNER_TOKEN_ENV: &str = "HOLOLIVE_TEST_POSTGRES_OWNER_TOKEN";
pub const ALLOW_EXTERNAL_ENV: &str = "HOLOLIVE_TEST_POSTGRES_ALLOW_EXTERNAL";
const SENTINEL: &str = "SELECT token FROM ci_ephemeral_sentinel LIMIT 1";

pub fn url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        let url = std::env::var(URL_ENV)
            .unwrap_or_else(|_| panic!("{URL_ENV} is required; run scripts/ci/rust-gate.sh"));
        if let Err(problem) = verify(&url) {
            panic!("test database: {problem}");
        }
        url
    })
}

fn verify(url: &str) -> Result<(), String> {
    let expected = std::env::var(OWNER_TOKEN_ENV).unwrap_or_default();
    let expected = expected.trim();
    if expected.is_empty() {
        let allowed = std::env::var(ALLOW_EXTERNAL_ENV).is_ok_and(|value| value == "true");
        return if allowed {
            Ok(())
        } else {
            Err(format!(
                "unproven database ownership; run scripts/ci/rust-gate.sh or opt in to a dedicated disposable server with {ALLOW_EXTERNAL_ENV}=true"
            ))
        };
    }
    if read_sentinel(url.to_owned())? == expected {
        Ok(())
    } else {
        Err("ownership sentinel mismatch".to_owned())
    }
}

fn read_sentinel(url: String) -> Result<String, String> {
    thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("start ownership check: {error}"))?
            .block_on(sentinel(&url))
    })
    .join()
    .map_err(|_| "ownership check panicked".to_owned())?
}

async fn sentinel(url: &str) -> Result<String, String> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .map_err(|error| format!("connect for ownership sentinel: {error}"))?;
    let driver = tokio::spawn(connection);
    let token = client
        .query_one(SENTINEL, &[])
        .await
        .and_then(|row| row.try_get::<_, String>(0))
        .map_err(|error| format!("read ownership sentinel: {error}"));
    driver.abort();
    token
}
