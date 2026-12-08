use std::path::PathBuf;

use hololive_scripttest::{
    Cmd, Harness, Output, fails, perm, read, remove, succeeds, symlink, write,
};

const INGRESS_TEMPLATE: &str =
    "events {}\nhttp { server { listen @BIND_IP@:30192; allow @BIND_IP@; } }\n";

struct IngressFixture {
    root: PathBuf,
    template: PathBuf,
    config: PathBuf,
}

impl IngressFixture {
    fn new(h: &Harness) -> Self {
        let root = h.temp_dir();
        let f = Self {
            template: root.join("deploy/nginx/admin-dashboard-ingress.conf.template"),
            config: root.join("rendered/admin-dashboard-ingress.conf"),
            root,
        };
        write(&f.template, INGRESS_TEMPLATE);
        f
    }

    fn prepare(&self, h: &Harness, bind_ip: Option<&str>) -> Output {
        let script = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/public-bind-mounts.sh"; prepare_admin_dashboard_ingress_bind_mount "$1""#;
        let cmd = Cmd::new(script)
            .arg(&self.root)
            .env("HOLOLIVE_INGRESS_CONF", &self.config);
        let cmd = match bind_ip {
            Some(ip) => cmd.env("HOLOLIVE_BOT_PORT_BIND_IP", ip),
            None => Cmd {
                script: format!("unset HOLOLIVE_BOT_PORT_BIND_IP; {script}"),
                ..cmd
            },
        };
        h.bash(&cmd)
    }
}

#[test]
fn renders_bind_ip() {
    let h = Harness::new();
    let f = IngressFixture::new(&h);
    succeeds("render", &f.prepare(&h, Some("100.100.1.9")));
    assert_eq!(perm(&f.config), 0o644, "rendered config mode");
    let got = read(&f.config);
    for want in ["listen 100.100.1.9:30192;", "allow 100.100.1.9;"] {
        assert!(
            got.contains(want),
            "rendered config missing {want:?}:\n{got}"
        );
    }
    assert!(
        !got.contains("@BIND_IP@"),
        "rendered config kept the placeholder:\n{got}"
    );
}

#[test]
fn replaces_stale_render() {
    let h = Harness::new();
    let f = IngressFixture::new(&h);
    write(&f.config, "stale\n");
    succeeds("re-render", &f.prepare(&h, Some("100.100.1.7")));
    let got = read(&f.config);
    assert!(
        got.contains("listen 100.100.1.7:30192;") && !got.contains("stale"),
        "re-render did not replace the stale config:\n{got}"
    );
}

#[test]
fn rejects_symlinked_config() {
    let h = Harness::new();
    let f = IngressFixture::new(&h);
    let target = f.root.join("target");
    write(&target, "unchanged\n");
    write(&f.config, "");
    remove(&f.config);
    symlink(&target, &f.config);
    fails("symlinked config", &f.prepare(&h, Some("100.100.1.9")));
    assert_eq!(read(&target), "unchanged\n", "symlink target changed");
}

#[test]
fn rejects_unsafe_inputs() {
    let h = Harness::new();
    let f = IngressFixture::new(&h);
    let target = f.root.join("target");
    write(&target, INGRESS_TEMPLATE);
    remove(&f.template);
    symlink(&target, &f.template);
    fails("symlinked template", &f.prepare(&h, Some("100.100.1.9")));

    fails(
        "missing bind IP",
        &IngressFixture::new(&h).prepare(&h, None),
    );
    fails(
        "non-literal bind IP",
        &IngressFixture::new(&h).prepare(&h, Some("127.0.0.1; include /tmp/injected.conf; #")),
    );
}
