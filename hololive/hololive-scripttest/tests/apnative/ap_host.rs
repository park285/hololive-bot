use std::path::{Path, PathBuf};

use hololive_scripttest::{
    Cmd, Harness, Output, executable, fails, path, read, root, succeeds, write,
};

pub const OSAKA_CONF: &str = r"AP_NAME=osaka
AP_SSH_HOST=unreachable.invalid
AP_SSH_HOST_KEY_ALIAS=ap-osaka
AP_RUNTIME_MODE=native
AP_APPROVE_DEPLOY_VAR=I_APPROVE_OSAKA_ACTIVE_ACTIVE_DEPLOY
AP_APPROVE_ROLLBACK_VAR=I_APPROVE_OSAKA_ACTIVE_ACTIVE_ROLLBACK
AP_BACKUP_PREFIX=osaka-active-active
AP_GLIBC_MAX=2.39
";

struct ApHostFixture {
    root: PathBuf,
    key: PathBuf,
}

impl ApHostFixture {
    fn new(h: &Harness) -> Self {
        let root = h.temp_dir();
        write(
            root.join("scripts/deploy/lib/collector-slots.tsv"),
            read(path("scripts/deploy/lib/collector-slots.tsv")),
        );
        write(root.join("scripts/deploy/ap-hosts/osaka.conf"), OSAKA_CONF);
        write(root.join("KR.key"), "");
        Self {
            key: root.join("KR.key"),
            root,
        }
    }

    fn conf(&self, name: &str, body: &str) {
        write(
            self.root
                .join(format!("scripts/deploy/ap-hosts/{name}.conf")),
            body,
        );
    }

    fn load(&self, h: &Harness, (root, host): (&Path, &str), after: &str) -> Output {
        let script = [
            r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-host.sh"
SSH_KEY="$KEY" ap_host_load "$1" "$2"
"#,
            after,
        ]
        .concat();
        h.bash(&Cmd::new(script).arg(root).arg(host).env("KEY", &self.key))
    }

    fn ssh_options(&self) -> String {
        format!(
            "-F /dev/null -i {} -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=10 -o SetEnv=LC_ALL=C -o SetEnv=LANG=C -o HostKeyAlias=ap-osaka",
            self.key.display()
        )
    }
}

#[test]
fn ap_host_load_builds_one_bounded_transport() {
    let h = Harness::new();
    let f = ApHostFixture::new(&h);
    let r = f.load(
        &h,
        (&f.root, "osaka"),
        r#"printf '%s\n' "$AP_SSH_USER" "${AP_SSH[*]}" "$AP_TARGET_CPU" "$(ap_rsync_rsh)" "$(ap_rsync_target ./payload/)""#,
    );
    succeeds("load osaka", &r);
    let options = f.ssh_options();
    let want = [
        "ubuntu".to_owned(),
        format!("ssh {options} ubuntu@unreachable.invalid"),
        "x86-64".to_owned(),
        format!("ssh {options}"),
        "ubuntu@unreachable.invalid:./payload/".to_owned(),
    ]
    .join("\n");
    let got = r.stdout.trim();
    assert_eq!(got, want, "transport");
}

#[test]
fn ap_host_load_validates_target_cpu_and_glibc() {
    let h = Harness::new();
    let f = ApHostFixture::new(&h);
    f.conf("osaka", &format!("{OSAKA_CONF}AP_TARGET_CPU=x86-64-v3\n"));
    let r = f.load(
        &h,
        (&f.root, "osaka"),
        r#"printf '%s %s' "$AP_TARGET_CPU" "$AP_GLIBC_MAX""#,
    );
    succeeds("x86-64-v3", &r);
    assert_eq!(r.stdout, "x86-64-v3 2.39", "target");

    f.conf("osaka", &format!("{OSAKA_CONF}AP_TARGET_CPU=v3\n"));
    fails(
        "unsupported target CPU",
        &f.load(&h, (&f.root, "osaka"), ""),
    );

    f.conf("osaka", &OSAKA_CONF.replacen("AP_GLIBC_MAX=2.39\n", "", 1));
    fails("missing glibc ceiling", &f.load(&h, (&f.root, "osaka"), ""));
}

#[test]
fn ap_host_load_rejects_invalid_confs() {
    let h = Harness::new();
    let f = ApHostFixture::new(&h);
    for (name, conf, message) in [
        (
            "missing-mode",
            OSAKA_CONF.replacen("AP_RUNTIME_MODE=native\n", "", 1),
            "missing AP_RUNTIME_MODE",
        ),
        (
            "compose-mode",
            OSAKA_CONF.replacen("AP_RUNTIME_MODE=native", "AP_RUNTIME_MODE=compose", 1),
            "AP_RUNTIME_MODE must be native",
        ),
    ] {
        f.conf(
            name,
            &conf.replacen("AP_NAME=osaka", &format!("AP_NAME={name}"), 1),
        );
        let r = f.load(&h, (&f.root, name), "");
        fails(name, &r);
        assert!(
            r.stderr.contains(message),
            "{name}: stderr missing {message:?}:\n{}",
            r.stderr
        );
    }

    let r = f.load(&h, (&f.root, "nonexistent-host"), "");
    fails("unknown host", &r);
    assert!(
        r.stderr.contains("Unknown AP host: nonexistent-host"),
        "unknown host stderr:\n{}",
        r.stderr
    );
}

#[test]
fn ap_remote_bash_fails_closed_with_bounded_ssh() {
    let h = Harness::new();
    let f = ApHostFixture::new(&h);
    let ssh = h.temp_dir().join("ssh");
    let argv = h.temp_dir().join("ssh.argv");
    executable(
        &ssh,
        r#"printf '%s\n' "$*" > "$AP_HOST_TEST_ARGV"
exit 255
"#,
    );

    let r = h.bash(
        &Cmd::new(
            r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-host.sh"
SSH_KEY="$KEY" ap_host_load "$1" osaka
AP_SSH[0]="$FAKE_SSH"
ap_remote_bash </dev/null
"#,
        )
        .arg(&f.root)
        .env("KEY", &f.key)
        .env("FAKE_SSH", &ssh)
        .env("AP_HOST_TEST_ARGV", &argv),
    );
    fails("unreachable host", &r);

    let got = read(&argv);
    for want in ["-o BatchMode=yes", "-o ConnectTimeout=10"] {
        assert!(got.contains(want), "ssh argv missing {want:?}: {got}");
    }
}

#[test]
fn repository_ap_host_confs_load() {
    let h = Harness::new();
    let f = ApHostFixture::new(&h);
    let dir = path("scripts/deploy/ap-hosts");
    let mut hosts: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .expect("read dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter_map(|name| name.strip_suffix(".conf").map(str::to_owned))
        .collect();
    hosts.sort();
    assert!(!hosts.is_empty(), "no repository AP host confs");

    for host in &hosts {
        let r = f.load(&h, (root(), host), r#"printf '%s' "$AP_SSH_USER""#);
        succeeds(host, &r);
        assert!(
            !r.stdout.is_empty(),
            "{host}: ap_host_load left AP_SSH_USER empty"
        );
    }
}
