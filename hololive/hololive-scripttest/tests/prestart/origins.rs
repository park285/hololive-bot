use std::path::Path;

use hololive_scripttest::{Harness, fails, perm, read, remove, size, succeeds, write};

use super::fixture::{API_UNIT, Host, Rejection, spawn};

pub const UNSUPPORTED_ORIGIN: &str = "unsupported Quadlet/systemd override origin:";

const QUADLET_GENERATOR: &str = "/usr/libexec/podman/quadlet";

const UNSUPPORTED_ORIGINS: &[&str] = &[
    "units/container.d/60-pool.conf",
    "units/hololive-.container.d/60-pool.conf",
    "units/hololive-collector-.container.d/60-pool.conf",
    "etc/containers/systemd/container.d/60-pool.conf",
    "run/containers/systemd/hololive-.container.d/60-pool.conf",
    "run/containers/systemd/users/hololive-.container.d/60-pool.conf",
    "usr/share/containers/systemd/nested/hololive-api.container.d/60-pool.conf",
    "run/containers/systemd/nested/hololive-api.container",
    "etc/systemd/system/hololive-api.service.d/60-pool.conf",
    "run/systemd/system/hololive-.service.d/60-pool.conf",
    "usr/lib/systemd/system/service.d/60-pool.conf",
    "run/systemd/generator/hololive-api.service.d/60-pool.conf",
    "run/systemd/generator.early/hololive-api.service",
    "etc/systemd/system/hololive-api.service",
    "custom-systemd/hololive-api.service.d/60-pool.conf",
];

const NEUTRAL_ORIGINS: &[&str] = &[
    "units/container.d/71-security.conf",
    "units/hololive-.container.d/72-security.conf",
    "etc/containers/systemd/hololive-api.container.d/73-security.conf",
    "usr/share/containers/systemd/nested/hololive-alarm-worker.container.d/74-security.conf",
];

const NEUTRAL_MCS: &str = "# host MCS\n[Container]\nSecurityLabelLevel=s0:c900,c901\n";

const IMPURE_SECURITY_BODIES: &[&str] = &[
    "[Service]\nSecurityLabelLevel=s0:c900,c901\n",
    "[Container]\nSecurityLabelLevel=\"s0:c900,c901\"\n",
    "[Container]\nSecurityLabelLevel=s0:c900,\\\nc901\n",
    "[Container]\nSecurityLabelLevel=s0:c900,c901\n[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
    "[Container]\nSecurityLabelLevel=s0:c900,c901\nSecurityLabelLevel=s0:c902,c903\n",
    "[Container]\nSecurityLabelLevel=s0:c900,c901\nSecurityLabelDisable=true\n",
];

const fn unsupported(label: &str) -> Rejection<'_> {
    Rejection {
        label,
        want: UNSUPPORTED_ORIGIN,
    }
}

#[test]
fn prestart_rejects_a_wildcard_admin_bind_before_writing_secrets() {
    let h = Harness::new();
    let mut host = Host::new(&h);
    host.set("HOLOLIVE_ADMIN_API_PORT_BIND_IP", "0.0.0.0");
    host.rejects_before_secrets(
        &Rejection {
            label: "wildcard admin bind",
            want: "",
        },
        API_UNIT,
        "",
    );
}

#[test]
fn prestart_writes_private_container_env_files() {
    let h = Harness::new();
    let host = Host::new(&h);
    for service in host.apps() {
        succeeds(&service, &host.start(&service));
        assert!(
            size(host.env_file(&service)) != 0,
            "{service} env file is empty"
        );
    }

    let env = read(host.env_file(API_UNIT));
    for want in ["POSTGRES_PASSWORD=runtime-secret\n", "APP_VERSION=13.3.0\n"] {
        assert!(env.contains(want), "api env missing {want:?}");
    }
    let mode = perm(host.env_file(API_UNIT));
    assert_eq!(mode, 0o600, "api env mode = {mode:o}");
}

fn pool_override(origin: &str) -> String {
    let section = if origin.contains("/systemd/system/")
        || origin.contains("/systemd/generator")
        || origin.starts_with("custom-systemd/")
    {
        "Service"
    } else {
        "Container"
    };
    format!("[{section}]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n")
}

#[test]
fn prestart_rejects_unknown_override_origins() {
    let h = Harness::new();
    let host = Host::new(&h);

    for origin in UNSUPPORTED_ORIGINS {
        write(host.path(origin), pool_override(origin));
        for service in host.apps() {
            let label = format!("{origin} ({service})");
            host.rejects_before_secrets(&unsupported(&label), &service, "");
        }
        remove(host.path(origin));
    }

    for key in ["QUADLET_UNIT_DIRS", "SYSTEMD_UNIT_PATH"] {
        let prelude = format!("export {key}={}", host.path("units").display());
        host.rejects_before_secrets(&unsupported(key), API_UNIT, &prelude);
    }

    for state in ["manager-environment", "manager-reload-required"] {
        write(host.path(state), "QUADLET_UNIT_DIRS=/unreviewed\n");
        host.rejects_before_secrets(&unsupported(state), API_UNIT, "");
        remove(host.path(state));
    }
}

#[test]
fn prestart_exact_drop_in_keeps_compose_precedence() {
    let h = Harness::new();
    let mut host = Host::new(&h);
    write(
        host.path("units/hololive-api.container.d/60-pool.conf"),
        "[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
    );
    host.set("ADMIN_API_POSTGRES_POOL_MAX_CONNS", "4");
    succeeds("exact drop-in", &host.start(API_UNIT));
    assert!(size(host.env_file(API_UNIT)) != 0, "api env file is empty");
}

#[test]
fn prestart_accepts_only_pure_security_origins() {
    let h = Harness::new();
    let host = Host::new(&h);

    for origin in NEUTRAL_ORIGINS {
        write(host.path(origin), NEUTRAL_MCS);
        succeeds(origin, &host.start(API_UNIT));
        write(
            host.path(origin),
            format!("{NEUTRAL_MCS}Environment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n"),
        );
        host.rejects_before_secrets(&unsupported(&format!("{origin} mixed")), API_UNIT, "");
        remove(host.path(origin));
    }

    let origin = NEUTRAL_ORIGINS[2];
    for body in IMPURE_SECURITY_BODIES {
        write(host.path(origin), body);
        host.rejects_before_secrets(&unsupported(body), API_UNIT, "");
    }

    write(host.path(origin), NEUTRAL_MCS);
    let base = Path::new(origin)
        .file_name()
        .expect("origin file name")
        .to_str()
        .expect("utf-8 origin");
    write(
        host.path(&format!("units/hololive-api.container.d/{base}")),
        "[Container]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=4\n",
    );
    host.rejects_before_secrets(&unsupported("same-name capacity drop-in"), API_UNIT, "");
}

#[test]
fn prestart_keeps_the_static_connection_budget() {
    let h = Harness::new();
    let mut host = Host::new(&h);
    host.set("BOT_POSTGRES_POOL_MAX_CONNS", "40");
    host.rejects_before_secrets(
        &Rejection {
            label: "exhausted budget",
            want: "",
        },
        API_UNIT,
        "",
    );
    host.unset("BOT_POSTGRES_POOL_MAX_CONNS");
    succeeds("within budget", &host.start(API_UNIT));
}

#[test]
fn prestart_waits_for_an_ipv6_admin_bind() {
    let h = Harness::new();
    let mut host = Host::new(&h);
    host.set("HOLOLIVE_ADMIN_API_PORT_BIND_IP", "fd7a:115c:a1e0::8");
    let r = host.prestart("exec() { timeout 20 \"$@\"; }", [API_UNIT]);
    succeeds("IPv6 admin bind", &r);
    assert!(size(host.env_file(API_UNIT)) != 0, "api env file is empty");
}

#[test]
fn prestart_rejects_drop_ins_on_generated_services() {
    if std::fs::metadata(QUADLET_GENERATOR).is_err() {
        eprintln!("skip: podman quadlet generator is not installed");
        return;
    }
    let h = Harness::new();
    let host = Host::new(&h);
    host.copy_glob("deploy/quadlet/hololive-bot/*.network");
    host.copy_glob("deploy/quadlet/hololive-bot/*.volume");

    let generated = host.path("run/systemd/generator");
    let out = spawn(
        &h,
        "env",
        [
            format!("QUADLET_UNIT_DIRS={}", host.path("units").display()),
            QUADLET_GENERATOR.to_owned(),
            generated.display().to_string(),
        ],
    );
    assert!(out.ok(), "quadlet generator: {out}");

    let drop_in = generated.join("hololive-api.service.d/60-pool.conf");
    succeeds("generated units", &host.start(API_UNIT));
    write(
        &drop_in,
        "[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
    );
    host.rejects_before_secrets(&unsupported("generated service drop-in"), API_UNIT, "");
    remove(&drop_in);
    succeeds("generated units again", &host.start(API_UNIT));
}

#[test]
fn valkey_prestart_publishes_only_on_the_tailnet() {
    let h = Harness::new();
    let mut host = Host::new(&h);
    host.set("VALKEY_BIND_IP", "0.0.0.0");
    let r = host.start("valkey-cache");
    fails("wildcard Valkey bind", &r);
    assert!(
        r.combined()
            .contains("Valkey bind must match the topology primary"),
        "valkey rejection:\n{r}"
    );
    host.set("VALKEY_BIND_IP", "100.100.1.8");
    succeeds("tailnet Valkey bind", &host.start("valkey-cache"));
}
