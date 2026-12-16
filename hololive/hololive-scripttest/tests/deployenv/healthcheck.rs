use hololive_scripttest::{path, read};

const API: &str = r#""--api-key-env","API_SECRET_KEY","https://127.0.0.1:30001/internal/ready","https://127.0.0.1:30006/health""#;
const WORKER: &str = r#""https://127.0.0.1:30007/health""#;
const CENTRAL: &str = r#""https://127.0.0.1:30025/ready""#;
const REMOTE: &str = r#""https://127.0.0.1:30015/ready""#;

fn command(operands: &str) -> String {
    format!(r#"["./bin/healthcheck","--container",{operands}]"#)
}

#[test]
fn regular_and_startup_checks_use_the_same_fixed_targets() {
    for (file, operands, startup) in [
        ("quadlet/hololive-bot/hololive-api", API, true),
        ("quadlet/hololive-bot/hololive-alarm-worker", WORKER, true),
        ("quadlet/hololive-bot/hololive-collector-c", CENTRAL, true),
        ("podman/iris-seoul/hololive-collector-b", REMOTE, true),
        ("podman/kapu/hololive-collector-d", REMOTE, false),
    ] {
        let unit = read(path(&format!("deploy/{file}.container")));
        let values = |key| {
            unit.lines()
                .filter_map(move |line| line.strip_prefix(key))
                .collect::<Vec<_>>()
        };
        let expected = command(operands);
        assert_eq!(values("HealthCmd="), [expected.as_str()], "{file}");
        assert_eq!(
            values("HealthStartupCmd="),
            startup.then_some(expected.as_str()).as_slice(),
            "{file}"
        );
        assert_eq!(values("HealthInterval="), ["30s"], "{file}");
    }
}

#[test]
fn image_checks_match_the_central_quadlets() {
    for (product, operands) in [
        ("api", API),
        ("alarm-worker", WORKER),
        ("collector", CENTRAL),
    ] {
        let dockerfile = read(path(&format!("hololive/hololive-{product}/Dockerfile")));
        let joined = dockerfile.replace("\\\n", "");
        let (_, health) = joined
            .rsplit_once("HEALTHCHECK ")
            .expect("image healthcheck");
        let (_, cmd) = health
            .lines()
            .next()
            .expect("instruction")
            .split_once("CMD ")
            .expect("exec form");
        assert_eq!(cmd.replace(' ', ""), command(operands), "{product}");
    }
}
