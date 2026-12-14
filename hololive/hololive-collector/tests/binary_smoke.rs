#![expect(
    clippy::disallowed_types,
    reason = "smoke tests run the built binaries"
)]

#[cfg(test)]
mod smoke {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream, UdpSocket};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_hololive-collector");
    const HEALTHCHECK: &str = env!("CARGO_BIN_EXE_hololive-collector-healthcheck");
    const PROFILE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/config/testdata/stack-worker-profile-collector.json"
    );
    const METRICS_KEY: &str = "smoke-metrics-key";
    const READY_WITHIN: Duration = Duration::from_secs(20);
    const STOP_WITHIN: Duration = Duration::from_secs(15);
    const POLL: Duration = Duration::from_millis(200);

    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                self.0.kill().ok();
                self.0.wait().ok();
            }
        }
    }

    struct Ports {
        h3: u16,
        metrics: u16,
    }

    fn free_ports() -> Ports {
        let udp = UdpSocket::bind("127.0.0.1:0").expect("udp port");
        let tcp = TcpListener::bind("127.0.0.1:0").expect("tcp port");
        Ports {
            h3: udp.local_addr().expect("udp addr").port(),
            metrics: tcp.local_addr().expect("tcp addr").port(),
        }
    }

    fn write_tls_fixtures(dir: &Path) {
        let ca_key = rcgen::KeyPair::generate().expect("CA key");
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("CA params");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        let ca = ca_params.self_signed(&ca_key).expect("CA cert");

        let leaf_key = rcgen::KeyPair::generate().expect("leaf key");
        let mut leaf_params =
            rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).expect("leaf params");
        leaf_params.is_ca = rcgen::IsCa::ExplicitNoCa;
        leaf_params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");

        std::fs::write(dir.join("ca.pem"), ca.pem()).expect("ca");
        std::fs::write(dir.join("cert.pem"), leaf.pem()).expect("cert");
        File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join("key.pem"))
            .expect("create PEM")
            .write_all(leaf_key.serialize_pem().as_bytes())
            .expect("write PEM");
    }

    fn fixtures(dir: &Path) {
        write_tls_fixtures(dir);
        let profile = std::fs::read_to_string(PROFILE).expect("profile fixture");
        assert!(profile.contains(r#""enabled": true"#));
        std::fs::write(
            dir.join("profile.json"),
            profile.replacen(r#""enabled": true"#, r#""enabled": false"#, 1),
        )
        .expect("profile");
    }

    fn spawn(dir: &Path, ports: &Ports) -> Child {
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        Command::new(COLLECTOR)
            .env_clear()
            .envs([
                ("APP_ENV", "development"),
                ("METRICS_API_KEY", METRICS_KEY),
                ("HOLOLIVE_HTTP_TRANSPORTS", "h3"),
                ("POSTGRES_USER", "hololive_collector_c"),
                ("POSTGRES_SSLMODE", "disable"),
                ("COLLECTOR_INSTANCE_ID", "collector-c"),
                ("COLLECTOR_RUNTIME_ALLOWED", "true"),
                ("HOLODEX_API_KEY", "smoke-holodex"),
            ])
            .env("SERVER_PORT", ports.h3.to_string())
            .env("HOLOLIVE_H3_ADDR", format!("127.0.0.1:{}", ports.h3))
            .env(
                "HOLOLIVE_METRICS_ADDR",
                format!("127.0.0.1:{}", ports.metrics),
            )
            .env("HOLOLIVE_H3_CERT_FILE", path("cert.pem"))
            .env("HOLOLIVE_H3_KEY_FILE", path("key.pem"))
            .env("STACK_WORKER_PROFILE_FILE", path("profile.json"))
            .env("LOG_DIR", path("logs"))
            .arg("--startup-timeout=10s")
            .stdin(Stdio::null())
            .stdout(File::create(dir.join("stdout")).expect("stdout"))
            .stderr(File::create(dir.join("stderr")).expect("stderr"))
            .spawn()
            .expect("collector starts")
    }

    fn ready(dir: &Path, ports: &Ports) -> bool {
        Command::new(HEALTHCHECK)
            .env_clear()
            .env("HEALTHCHECK_CA_CERT_FILE", dir.join("ca.pem"))
            .arg(format!("https://127.0.0.1:{}/ready", ports.h3))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn await_ready(child: &mut Child, dir: &Path, ports: &Ports) {
        let deadline = Instant::now() + READY_WITHIN;
        while !ready(dir, ports) {
            let exited = child.try_wait().expect("collector status");
            assert!(
                exited.is_none(),
                "collector exited early: {exited:?}\n{}",
                output(dir)
            );
            assert!(
                Instant::now() < deadline,
                "collector never became ready\n{}",
                output(dir)
            );
            sleep(POLL);
        }
    }

    fn get(ports: &Ports, path: &str, key: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", ports.metrics)).expect("metrics");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-api-key: {key}\r\nConnection: close\r\n\r\n"
        )
        .expect("request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("response");
        response
    }

    fn terminate(child: &mut Child) -> ExitStatus {
        let status = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("kill");
        assert!(status.success());
        let deadline = Instant::now() + STOP_WITHIN;
        loop {
            if let Some(status) = child.try_wait().expect("collector status") {
                return status;
            }
            assert!(Instant::now() < deadline, "collector ignored SIGTERM");
            sleep(POLL);
        }
    }

    fn output(dir: &Path) -> String {
        ["stdout", "stderr"]
            .map(|name| std::fs::read_to_string(dir.join(name)).unwrap_or_default())
            .join("\n")
    }

    fn assert_workers(ports: &Ports) {
        let workers = get(ports, "/diagnostics/workers", METRICS_KEY);
        assert!(workers.starts_with("HTTP/1.1 200"), "{workers}");
        assert!(
            workers.contains("content-type: application/json\r\n"),
            "{workers}"
        );
        assert!(
            workers.contains(r#""role":"collector","#) && workers.contains(r#""complete":true"#),
            "{workers}"
        );
        let denied = get(ports, "/diagnostics/workers", "wrong-key");
        assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");
        assert_eq!(
            denied.lines().next(),
            get(ports, "/metrics", "wrong-key").lines().next()
        );
    }

    #[test]
    fn the_binary_serves_readiness_and_metrics_and_stops_on_sigterm() {
        let dir = TempDir::new().expect("dir");
        fixtures(dir.path());
        let ports = free_ports();
        let mut running = Running(spawn(dir.path(), &ports));
        await_ready(&mut running.0, dir.path(), &ports);
        let metrics = get(&ports, "/metrics", METRICS_KEY);
        assert_workers(&ports);
        assert!(metrics.starts_with("HTTP/1.1 200"), "{metrics}");
        assert!(
            metrics.contains("iris_stack_worker_admissions_total"),
            "{metrics}"
        );
        let status = terminate(&mut running.0);
        let logs = output(dir.path());
        assert!(status.success(), "{status:?}\n{logs}");
        for event in [
            "Collector starting...",
            "collector_started",
            "collector_stopped",
        ] {
            assert!(logs.contains(event), "missing {event}\n{logs}");
        }
    }
}
