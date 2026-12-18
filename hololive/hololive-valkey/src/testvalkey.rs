use hololive_shared::secret::Secret;

use crate::Config;

const HOST_ENV: &str = "HOLOLIVE_TEST_VALKEY_HOST";
const PORT_ENV: &str = "HOLOLIVE_TEST_VALKEY_PORT";
const CA_ENV: &str = "HOLOLIVE_TEST_VALKEY_CA";
const USER_ENV: &str = "HOLOLIVE_TEST_VALKEY_USER";
const PASSWORD_ENV: &str = "HOLOLIVE_TEST_VALKEY_PASSWORD";
const API_PASSWORD_ENV: &str = "HOLOLIVE_TEST_VALKEY_API_PASSWORD";
const WORKER_PASSWORD_ENV: &str = "HOLOLIVE_TEST_VALKEY_WORKER_PASSWORD";

#[derive(Clone, Copy, Debug)]
pub enum Service {
    Api,
    Worker,
}

fn required(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is required; run scripts/ci/rust-gate.sh"))
}

pub fn config(db: i64) -> Config {
    connect_as(required(USER_ENV), required(PASSWORD_ENV), db)
}

pub fn service(service: Service, db: i64) -> Config {
    let (username, password) = match service {
        Service::Api => ("hololive-api", API_PASSWORD_ENV),
        Service::Worker => ("hololive-worker", WORKER_PASSWORD_ENV),
    };
    connect_as(username.to_owned(), required(password), db)
}

fn connect_as(username: String, password: String, db: i64) -> Config {
    Config {
        host: required(HOST_ENV),
        port: required(PORT_ENV).parse().expect("test valkey port"),
        username,
        password: Secret::new(password),
        db,
        socket_path: String::new(),
        tls_ca_file: required(CA_ENV),
    }
}
