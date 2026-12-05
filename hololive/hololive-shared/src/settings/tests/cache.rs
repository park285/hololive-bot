use crate::secret::Secret;
use crate::settings::{CacheSettings, PortOutOfRange};
use crate::valkey;

fn settings(port: i64) -> CacheSettings {
    CacheSettings {
        host: "valkey".to_owned(),
        port,
        username: "worker".to_owned(),
        password: Secret::new("fixture-password"),
        db: 3,
        socket_path: String::new(),
        tls_ca_file: "/run/valkey/ca.pem".to_owned(),
    }
}

#[test]
fn cache_settings_carry_every_field_into_the_valkey_config() {
    let config = valkey::Config::try_from(&settings(6380)).expect("in range");

    assert_eq!(
        (
            config.host.as_str(),
            config.port,
            config.username.as_str(),
            config.password.expose(),
            config.db,
            config.socket_path.as_str(),
            config.tls_ca_file.as_str(),
        ),
        (
            "valkey",
            6380,
            "worker",
            "fixture-password",
            3,
            "",
            "/run/valkey/ca.pem"
        )
    );
}

#[test]
fn cache_ports_outside_the_u16_range_are_refused_by_value() {
    for port in [0, 65_535] {
        assert_eq!(
            valkey::Config::try_from(&settings(port)).map(|config| config.port),
            Ok(u16::try_from(port).expect("edge fits")),
            "{port}"
        );
    }
    for port in [-1, 65_536] {
        let refused = valkey::Config::try_from(&settings(port)).map(|config| config.port);
        assert_eq!(refused, Err(PortOutOfRange { port }));
        assert_eq!(
            PortOutOfRange { port }.to_string(),
            format!("CACHE_PORT {port} is outside 0..=65535")
        );
    }
}
