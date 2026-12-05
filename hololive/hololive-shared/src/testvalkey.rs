use crate::secret::Secret;
use crate::valkey::Config;

const HOST_ENV: &str = "HOLOLIVE_TEST_VALKEY_HOST";
const PORT_ENV: &str = "HOLOLIVE_TEST_VALKEY_PORT";
const CA_ENV: &str = "HOLOLIVE_TEST_VALKEY_CA";
const USER_ENV: &str = "HOLOLIVE_TEST_VALKEY_USER";
const PASSWORD_ENV: &str = "HOLOLIVE_TEST_VALKEY_PASSWORD";

fn required(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is required; run scripts/ci/rust-gate.sh"))
}

pub fn config(db: i64) -> Config {
    Config {
        host: required(HOST_ENV),
        port: required(PORT_ENV).parse().expect("test valkey port"),
        username: required(USER_ENV),
        password: Secret::new(required(PASSWORD_ENV)),
        db,
        socket_path: String::new(),
        tls_ca_file: required(CA_ENV),
    }
}
