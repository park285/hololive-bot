mod cancel;
mod direct;
mod live;
mod pool;
mod scram;
mod statement;
mod tls;

use std::assert_matches;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use hololive_shared::secret::Secret;

use super::fixture;
use super::{
    AcquirePolicy, CancelPolicy, Config, ConfigError, Endpoint, Options, Pool, QueryExecMode,
    RuntimeParams, Tls,
};

fn sample_config(tls: Tls) -> Config {
    Config {
        endpoint: Endpoint::Tcp {
            host: "db.invalid".to_owned(),
            port: 5432,
        },
        user: "hololive".to_owned(),
        password: Some(Secret::new("s3cret-value")),
        database: "hololive".to_owned(),
        tls,
    }
}

#[test]
fn ssl_modes_accept_only_disable_and_verify_full() {
    assert_eq!(Tls::parse(" Disable ", "/ignored"), Ok(Tls::Disable));
    assert_eq!(
        Tls::parse("VERIFY-FULL", " /etc/ca.pem "),
        Ok(Tls::VerifyFull {
            root_cert: PathBuf::from("/etc/ca.pem")
        })
    );
    assert_eq!(
        Tls::parse(" ", "/etc/ca.pem"),
        Err(ConfigError::SslModeRequired)
    );
    assert_eq!(
        Tls::parse("verify-full", " "),
        Err(ConfigError::RootCertRequired)
    );
    assert_eq!(
        Tls::parse("strict", "/etc/ca.pem"),
        Err(ConfigError::SslModeInvalid)
    );
    assert_eq!(
        Tls::parse("verify\u{a0}full", "/etc/ca.pem"),
        Err(ConfigError::SslModeInvalid)
    );
}

#[test]
fn downgrade_capable_ssl_modes_are_rejected() {
    for mode in ["allow", "prefer", "require", "verify-ca"] {
        assert_eq!(
            Tls::parse(mode, "/etc/ca.pem"),
            Err(ConfigError::SslModeUnsupported(mode))
        );
    }
}

#[test]
fn only_expired_limits_are_timeouts() {
    use super::Error;

    let driver = || {
        "port=invalid"
            .parse::<tokio_postgres::Config>()
            .expect_err("invalid port")
    };
    let refused = || io::Error::from(io::ErrorKind::ConnectionRefused);
    for (error, timeout) in [
        (Error::AcquireTimeout, true),
        (Error::ConnectTimeout, true),
        (Error::StartupPingTimeout, true),
        (Error::DeadlineExceeded, true),
        (Error::Config(ConfigError::HostRequired), false),
        (Error::Connect(driver()), false),
        (Error::Resolve(refused()), false),
        (Error::Dial(refused()), false),
        (Error::Db(driver()), false),
        (Error::Discarded, false),
        (Error::PoolClosed, false),
    ] {
        assert_eq!(error.is_timeout(), timeout, "{error:?}");
    }
}

#[test]
fn query_exec_mode_accepts_only_cache_statement() {
    assert_eq!(
        "".parse::<QueryExecMode>(),
        Ok(QueryExecMode::CacheStatement)
    );
    assert_eq!(
        " Cache_Statement ".parse::<QueryExecMode>(),
        Ok(QueryExecMode::CacheStatement)
    );
    for mode in ["cache_describe", "describe_exec", "exec", "simple_protocol"] {
        assert_eq!(
            mode.parse::<QueryExecMode>(),
            Err(ConfigError::QueryExecModeUnsupported(mode))
        );
    }
    assert_eq!(
        "prepared".parse::<QueryExecMode>(),
        Err(ConfigError::QueryExecModeInvalid)
    );
}

#[test]
fn config_validation_rejects_incomplete_endpoints() {
    let mut config = sample_config(Tls::Disable);
    assert_eq!(config.validate(), Ok(()));
    config.endpoint = Endpoint::Tcp {
        host: " ".to_owned(),
        port: 5432,
    };
    assert_eq!(config.validate(), Err(ConfigError::HostRequired));
    config.endpoint = Endpoint::Tcp {
        host: "db".to_owned(),
        port: 0,
    };
    assert_eq!(config.validate(), Err(ConfigError::PortInvalid));
    config.endpoint = Endpoint::Socket {
        directory: PathBuf::from("/run/postgresql"),
        port: 5432,
    };
    assert_eq!(config.validate(), Ok(()));
    config.tls = Tls::VerifyFull {
        root_cert: PathBuf::from("/etc/ca.pem"),
    };
    assert_eq!(config.validate(), Err(ConfigError::SocketTls));
    config.tls = Tls::Disable;
    config.user.clear();
    assert_eq!(config.validate(), Err(ConfigError::UserRequired));
}

#[test]
fn options_validation_rejects_bad_capacity() {
    let valid = fixture::options();
    assert_eq!(valid.validate(), Ok(()));
    let mut options = valid.clone();
    options.pool.max_conns = 0;
    assert_eq!(options.validate(), Err(ConfigError::MaxConnsRequired));
    options = valid.clone();
    options.pool.min_conns = 5;
    assert_eq!(
        options.validate(),
        Err(ConfigError::MinConnsAboveMax { min: 5, max: 4 })
    );
    options = valid.clone();
    options.pool.acquire_ping_timeout = Duration::ZERO;
    assert_eq!(options.validate(), Err(ConfigError::DurationsRequired));
    options = valid;
    options.startup_ping_timeout = Duration::ZERO;
    assert_eq!(options.validate(), Err(ConfigError::DurationsRequired));
}

#[test]
fn options_validation_rejects_bad_policies() {
    let mut options = fixture::options();
    options.cancel = Some(CancelPolicy {
        cancel_delay: Duration::from_secs(1),
        deadline_delay: Duration::from_secs(1),
    });
    assert_eq!(options.validate(), Err(ConfigError::CancelPolicyInvalid));
    options.cancel = None;
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 4,
        timeout: Duration::from_secs(1),
    });
    assert_eq!(options.validate(), Err(ConfigError::AcquirePolicyInvalid));
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 1,
        timeout: Duration::ZERO,
    });
    assert_eq!(options.validate(), Err(ConfigError::AcquirePolicyInvalid));
    options.acquire = Some(AcquirePolicy {
        reserved_conns: 3,
        timeout: Duration::from_secs(1),
    });
    assert_eq!(options.validate(), Ok(()));
}

#[test]
fn runtime_params_become_escaped_startup_options() {
    let params = RuntimeParams::default()
        .set("statement_timeout", "30000")
        .and_then(|params| params.set("application_name", "hololive-api"))
        .and_then(|params| params.set("search_path", r"a b\c"))
        .expect("valid runtime params");
    assert_eq!(
        params.options(),
        r"-c search_path=a\ b\\c -c statement_timeout=30000"
    );
    let invalid = [
        ("", "1"),
        ("bad name", "1"),
        ("name", "a\0b"),
        ("näme", "1"),
    ];
    for (name, value) in invalid {
        assert_eq!(
            RuntimeParams::default().set(name, value),
            Err(ConfigError::RuntimeParamInvalid)
        );
    }
}

#[test]
fn startup_options_become_runtime_params() {
    let params = RuntimeParams::default()
        .with_startup_options(
            r"  -c default_transaction_read_only=on -csearch_path=decoy,public --statement-timeout=5s -c application_name=a\ b\\c ",
        )
        .expect("libpq option forms");
    let expected = RuntimeParams::default()
        .set("default_transaction_read_only", "on")
        .and_then(|params| params.set("search_path", "decoy,public"))
        .and_then(|params| params.set("statement_timeout", "5s"))
        .and_then(|params| params.set("application_name", r"a b\c"))
        .expect("expected params");
    assert_eq!(params, expected);
    assert_eq!(
        RuntimeParams::default().with_startup_options(" \t"),
        Ok(RuntimeParams::default())
    );
    for malformed in ["-c", "-x name=value", "name=value", "-c name"] {
        assert_eq!(
            RuntimeParams::default().with_startup_options(malformed),
            Err(ConfigError::StartupOptionsInvalid),
            "{malformed}"
        );
    }
    for invalid_name in ["--=value", r"-c bad\ name=1"] {
        assert_eq!(
            RuntimeParams::default().with_startup_options(invalid_name),
            Err(ConfigError::RuntimeParamInvalid),
            "{invalid_name}"
        );
    }
}

#[test]
fn rendered_startup_options_parse_back_to_the_same_params() {
    let values = [
        "plain",
        "two words",
        r"back\slash",
        "tab\tnew\nline",
        " edge ",
        "=equals=",
        "-c",
    ];
    for value in values {
        let params = RuntimeParams::default()
            .set("search_path", value)
            .and_then(|params| params.set("work_mem", "64kB"))
            .expect("valid params");
        let reparsed = RuntimeParams::default()
            .with_startup_options(&params.options())
            .expect("rendered options parse");
        assert_eq!(reparsed, params, "{value:?}");
    }
}

#[test]
fn debug_output_never_reveals_the_password() {
    let config = sample_config(Tls::Disable);
    let rendered = format!("{config:?}");
    assert!(!rendered.contains("s3cret-value"));
    assert!(rendered.contains("Secret(***)"));
    let client = config.client_config(&RuntimeParams::default(), Duration::from_secs(1));
    assert!(!format!("{client:?}").contains("s3cret-value"));
}

#[test]
fn preflight_checks_root_certificates_without_dialing() {
    let unreadable = sample_config(Tls::VerifyFull {
        root_cert: PathBuf::from("/nonexistent/ca.pem"),
    });
    assert_matches!(
        Pool::preflight(&unreadable, &fixture::options()),
        Err(super::Error::Config(ConfigError::RootCertUnreadable)),
    );
    let not_pem = sample_config(Tls::VerifyFull {
        root_cert: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")),
    });
    assert_matches!(
        Pool::preflight(&not_pem, &fixture::options()),
        Err(super::Error::Config(ConfigError::RootCertInvalid)),
    );
    let mut capacity = fixture::options();
    capacity.pool.min_conns = 9;
    assert_matches!(
        Pool::preflight(&sample_config(Tls::Disable), &capacity),
        Err(super::Error::Config(ConfigError::MinConnsAboveMax {
            min: 9,
            max: 4
        })),
    );
    assert!(Pool::preflight(&sample_config(Tls::Disable), &fixture::options()).is_ok());
}

#[test]
fn options_without_cancel_or_acquire_policies_are_valid() {
    let options = Options {
        cancel: None,
        acquire: None,
        after_connect: None,
        ..fixture::options()
    };
    assert_eq!(options.validate(), Ok(()));
}

#[test]
fn startup_options_split_and_escape_every_c_isspace_byte() {
    let vertical_tab = RuntimeParams::default()
        .set("search_path", "public\x0b-c\x0bwork_mem=1GB")
        .expect("value");
    assert_eq!(
        vertical_tab.options(),
        "-c search_path=public\\\x0b-c\\\x0bwork_mem=1GB"
    );
    assert_eq!(
        RuntimeParams::default().with_startup_options(&vertical_tab.options()),
        Ok(vertical_tab)
    );
    let split = RuntimeParams::default()
        .with_startup_options("-c lock_timeout=1s\x0b-c statement_timeout=2s")
        .expect("vertical tab separates options");
    let expected = RuntimeParams::default()
        .set("lock_timeout", "1s")
        .and_then(|params| params.set("statement_timeout", "2s"))
        .expect("expected");
    assert_eq!(split, expected);
    assert_eq!(
        RuntimeParams::default().with_startup_options(r"-c lock_timeout=1s\"),
        Err(ConfigError::StartupOptionsInvalid)
    );
}
