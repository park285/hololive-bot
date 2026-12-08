use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use hololive_scripttest::{
    Cmd, Harness, Output, executable, fails, perm, read, remove, succeeds, symlink, write,
};

use super::fixture::{ALARM_UNIT, API_UNIT, Host, Rejection};

const SYNTHETIC_SECRETS: &[&str] = &[
    "runtime-secret",
    "alarm-secret",
    "collector-secret",
    "synthetic-holodex",
    "injected-secret",
];

const UNEXPECTED_OPERATION: &str = r#"printf '%s\n' "${0##*/}" >> "$HOLOLIVE_QUADLET_TEST_ROOT/unexpected-operations"
exit 93
"#;

const RENDER_FROM_COMPOSE: &str = r#"exec bash "$SCRIPTTEST_ROOT/scripts/deploy/quadlet-prestart.sh" --render-env hololive-api "$1""#;

const INVALID_COMPOSE_LINES: &[&str] = &[
    "INVALID",
    "BAD KEY=value",
    "LIVE_LOGS_PATH=duplicate",
    "SPACE= value",
    "SPACE=value ",
    "COMMAND=$(id)",
    "COMMAND=`id`",
    "CONTROL=a\x01b",
];

const API_REQUIRED_INPUTS: &[&str] = &[
    "HOLOLIVE_DB_PASSWORD",
    "LIVE_LOGS_PATH",
    "VALKEY_BIND_IP",
    "HOLOLIVE_API_PORT_BIND_IP",
    "HOLOLIVE_ADMIN_API_PORT_BIND_IP",
    "HOLOLIVE_H3_SERVER_NAME",
];

const ALARM_REQUIRED_INPUTS: &[&str] = &[
    "HOLOLIVE_ALARM_WORKER_PASSWORD",
    "LIVE_LOGS_PATH",
    "VALKEY_BIND_IP",
];

struct RenderHost<'h> {
    host: Host<'h>,
    normal: HashMap<String, String>,
}

impl<'h> RenderHost<'h> {
    fn new(h: &'h Harness) -> Self {
        let mut host = Host::new(h);
        write(
            host.path("secrets/alarm-worker.env"),
            "WORKER_SECRET=synthetic\n",
        );
        write(
            host.path("secrets/collector.env"),
            "COLLECTOR_SECRET=synthetic\n",
        );
        host.set("HOLODEX_API_KEY", "synthetic-holodex");
        host.set("HOLOLIVE_METRICS_PORT_BIND_IP", "100.100.1.8");

        let mut normal = HashMap::new();
        for unit in host.apps() {
            succeeds(&unit, &host.start(&unit));
            normal.insert(unit.clone(), read(host.env_file(&unit)));
        }

        fs::rename(host.path("bin"), host.path("online-bin")).expect("rename bin");
        for command in [
            "ip",
            "tailscale",
            "nft",
            "systemctl",
            "podman",
            "docker",
            "sleep",
            "install",
        ] {
            executable(host.path(&format!("bin/{command}")), UNEXPECTED_OPERATION);
        }
        Self { host, normal }
    }

    fn render(&self, prelude: &str, unit: &str, dir: &Path) -> Output {
        self.host
            .prestart(prelude, [Path::new("--render-env"), Path::new(unit), dir])
    }

    fn render_version(&self, unit: &str, dir: &Path, version: &str) -> Output {
        self.host.prestart(
            "",
            [
                Path::new("--render-env"),
                Path::new(unit),
                dir,
                Path::new("--app-version"),
                Path::new(version),
            ],
        )
    }

    fn assert_no_host_operations(&self) {
        let record = self.host.path("unexpected-operations");
        assert!(
            fs::metadata(&record).is_err(),
            "render touched host commands: {}",
            read(&record)
        );
    }

    fn assert_private_output(&self, res: &Output, dir: &Path, unit: &str) {
        succeeds(&format!("render {unit}"), res);
        assert!(
            res.combined().is_empty(),
            "render {unit} printed diagnostics:\n{res}"
        );
        let dir_mode = perm(dir);
        assert_eq!(dir_mode, 0o700, "output dir mode = {dir_mode:o}");
        let file = dir.join(format!("{unit}.env"));
        let file_mode = perm(&file);
        assert_eq!(file_mode, 0o600, "{} mode = {file_mode:o}", file.display());
        let got = read(&file);
        let want = &self.normal[unit];
        assert_eq!(
            &got, want,
            "{unit} differs from the normal prestart output:\n{got}\nwant:\n{want}"
        );
        let n = entries(dir);
        assert_eq!(n, 1, "output dir holds {n} entries");
        self.assert_no_host_operations();
    }

    fn assert_rejected(&self, label: &str, res: &Output, dir: &Path) {
        fails(label, res);
        if fs::metadata(dir).is_ok_and(|info| info.is_dir()) {
            assert_eq!(
                entries(dir),
                0,
                "{label}: rejected render left files in {}",
                dir.display()
            );
        }
        self.assert_no_host_operations();
        let output = res.combined();
        for secret in SYNTHETIC_SECRETS {
            assert!(
                !output.contains(secret),
                "{label}: diagnostics expose {secret}"
            );
        }
    }

    fn rejects(&self, expect: &Rejection<'_>, res: &Output, dir: &Path) {
        self.assert_rejected(expect.label, res, dir);
        assert!(
            expect.want.is_empty() || res.combined().contains(expect.want),
            "{}: diagnostics missing {:?}:\n{res}",
            expect.label,
            expect.want
        );
    }
}

fn private_dir(h: &Harness) -> PathBuf {
    let dir = h.temp_dir().join("out");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .expect("create private output dir");
    dir
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .count()
}

#[test]
fn render_env_matches_prestart_without_touching_runtime_state() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    for unit in r.host.apps() {
        write(r.host.env_file(&unit), "POSTGRES_PASSWORD=stale-secret\n");
        let dir = private_dir(&h);
        r.assert_private_output(&r.render("", &unit, &dir), &dir, &unit);
        assert_eq!(
            read(r.host.env_file(&unit)),
            "POSTGRES_PASSWORD=stale-secret\n",
            "render replaced the runtime env of {unit}"
        );
    }

    fs::rename(r.host.path("run"), r.host.path("previous-run")).expect("rename run");
    for unit in r.host.apps() {
        let dir = private_dir(&h);
        r.assert_private_output(&r.render("", &unit, &dir), &dir, &unit);
        assert!(
            fs::metadata(r.host.path("run")).is_err(),
            "render created the runtime directory"
        );
    }
}

#[test]
fn render_env_uses_the_service_input() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    let dir = private_dir(&h);
    let res = r.render(
        "export HOLOLIVE_DB_PASSWORD=service-override\nunset HOLODEX_API_KEY",
        API_UNIT,
        &dir,
    );
    succeeds("service input", &res);
    assert!(
        res.combined().is_empty(),
        "render printed diagnostics:\n{res}"
    );
    let env = read(dir.join("hololive-api.env"));
    for want in ["POSTGRES_PASSWORD=service-override\n", "HOLODEX_API_KEY=\n"] {
        assert!(env.contains(want), "rendered env missing {want:?}");
    }
}

#[test]
fn render_env_rejects_missing_or_multiline_inputs() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    let slot = &r.host.slot;
    let required = [
        (API_UNIT, API_REQUIRED_INPUTS.to_vec()),
        (ALARM_UNIT, ALARM_REQUIRED_INPUTS.to_vec()),
        (
            slot.unit.as_str(),
            vec![slot.password_key.as_str(), "LIVE_LOGS_PATH"],
        ),
    ];

    for (unit, keys) in required {
        for key in keys {
            let dir = private_dir(&h);
            let label = format!("{unit} without {key}");
            let res = r.render(&format!("unset {key}"), unit, &dir);
            r.rejects(
                &Rejection {
                    label: &label,
                    want: key,
                },
                &res,
                &dir,
            );
        }
        let dir = private_dir(&h);
        let label = format!("{unit} multiline");
        let res = r.render(
            "export HOLODEX_API_KEY=$'injected-secret\\nSECOND=value'",
            unit,
            &dir,
        );
        r.rejects(
            &Rejection {
                label: &label,
                want: "",
            },
            &res,
            &dir,
        );
    }
}

#[test]
fn render_env_rejects_invalid_env_files() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    for line in INVALID_COMPOSE_LINES {
        let mut lines = r.host.compose.clone();
        lines.push((*line).to_owned());
        write(
            r.host.path("compose.env"),
            format!("{}\n", lines.join("\n")),
        );
        let dir = private_dir(&h);
        let res = h.bash(
            &Cmd::new(RENDER_FROM_COMPOSE)
                .arg(&dir)
                .env("HOLOLIVE_QUADLET_TEST_ROOT", &r.host.root)
                .bin(r.host.path("bin")),
        );
        let label = format!("compose line {line}");
        r.rejects(
            &Rejection {
                label: &label,
                want: "compose env file is invalid",
            },
            &res,
            &dir,
        );
    }
    r.host.write_compose();
    assert_invalid_container_envs_rejected(&h, &r);
}

fn assert_invalid_container_envs_rejected(h: &Harness, r: &RenderHost<'_>) {
    for (unit, file) in [
        (API_UNIT, "bot.env"),
        (ALARM_UNIT, "alarm-worker.env"),
        (r.host.slot.unit.as_str(), "collector.env"),
    ] {
        let path = r.host.path(&format!("secrets/{file}"));
        let original = read(&path);
        write(&path, "INVALID\n");
        let dir = private_dir(h);
        let label = format!("{unit} container env");
        r.rejects(
            &Rejection {
                label: &label,
                want: "container env file is invalid",
            },
            &r.render("", unit, &dir),
            &dir,
        );
        write(&path, original);
    }
}

#[test]
fn render_env_validates_the_app_version() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    let version = r.host.path("deploy/hololive/hololive-api/VERSION");
    remove(&version);

    let dir = private_dir(&h);
    r.rejects(
        &Rejection {
            label: "missing VERSION",
            want: "VERSION is missing",
        },
        &r.render("", API_UNIT, &dir),
        &dir,
    );

    let dir = private_dir(&h);
    let res = r.render_version(API_UNIT, &dir, "13.2.0-rc.1+retained");
    succeeds("retained version", &res);
    assert!(
        read(dir.join("hololive-api.env")).contains("APP_VERSION=13.2.0-rc.1+retained\n"),
        "retained version was not rendered"
    );

    write(&version, "13.3.0\n");
    assert_invalid_versions_rejected(&h, &r);
}

fn assert_invalid_versions_rejected(h: &Harness, r: &RenderHost<'_>) {
    for bad in ["", "13.2.0%unsafe", "13.2.0 unsafe", "13.2.0\nOTHER=value"] {
        let dir = private_dir(h);
        r.assert_rejected(
            &format!("version {bad}"),
            &r.render_version(API_UNIT, &dir, bad),
            &dir,
        );
    }
    for unit in [ALARM_UNIT, r.host.slot.unit.as_str()] {
        let dir = private_dir(h);
        r.assert_rejected(
            &format!("{unit} with app version"),
            &r.render_version(unit, &dir, "13.2.0"),
            &dir,
        );
    }
    for unit in [
        "holo-postgres",
        "admin-dashboard-ingress",
        "collector-enabled",
        "../hololive-api",
    ] {
        let dir = private_dir(h);
        r.assert_rejected(
            &format!("unsupported unit {unit}"),
            &r.render("", unit, &dir),
            &dir,
        );
    }
}

#[test]
fn render_env_refuses_unsafe_output_directories() {
    let h = Harness::new();
    let r = RenderHost::new(&h);
    let base = h.temp_dir();
    fs::rename(r.host.path("run"), r.host.path("previous-run")).expect("rename run");

    let public = base.join("public");
    fs::DirBuilder::new()
        .mode(0o755)
        .create(&public)
        .expect("create public output dir");
    r.assert_rejected("public output", &r.render("", API_UNIT, &public), &public);
    let mode = perm(&public);
    assert_eq!(mode, 0o755, "public output mode changed to {mode:o}");

    let absent = base.join("absent");
    r.assert_rejected("absent output", &r.render("", API_UNIT, &absent), &absent);
    assert!(
        fs::metadata(&absent).is_err(),
        "render created the absent output directory"
    );

    let target = private_dir(&h);
    let link = base.join("link");
    symlink(&target, &link);
    r.assert_rejected("symlinked output", &r.render("", API_UNIT, &link), &target);

    assert_existing_outputs_kept(&h, &r, &base);
    assert_runtime_directory_refused(&r);
}

fn assert_existing_outputs_kept(h: &Harness, r: &RenderHost<'_>, base: &Path) {
    let existing = private_dir(h);
    write(existing.join("hololive-api.env"), "do-not-overwrite\n");
    fails("overwrite", &r.render("", API_UNIT, &existing));
    assert_eq!(
        read(existing.join("hololive-api.env")),
        "do-not-overwrite\n",
        "render overwrote an existing output"
    );

    let dangling = private_dir(h);
    symlink(base.join("nonexistent"), dangling.join("hololive-api.env"));
    fails(
        "dangling output symlink",
        &r.render("", API_UNIT, &dangling),
    );
    assert!(
        fs::metadata(base.join("nonexistent")).is_err(),
        "render followed a dangling output symlink"
    );
}

fn assert_runtime_directory_refused(r: &RenderHost<'_>) {
    assert!(
        fs::metadata(r.host.path("run")).is_err(),
        "render created the runtime directory"
    );
    let preview = r.host.path("run/preview");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&preview)
        .expect("create preview dir");
    r.assert_rejected(
        "output inside the runtime directory",
        &r.render("", API_UNIT, &preview),
        &preview,
    );
}
