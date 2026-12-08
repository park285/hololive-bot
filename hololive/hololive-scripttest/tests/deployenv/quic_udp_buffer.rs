use hololive_scripttest::{Cmd, Harness, fails, succeeds, write};

type Case = (&'static str, &'static [(&'static str, &'static str)], bool);

const HIGH: (&str, &str) = (
    "etc/sysctl.d/10-high.conf",
    "net.core.rmem_max=2048\nnet.core.wmem_max=2048\n",
);
const OVERRIDE: &str = "etc/sysctl.d/90-low-override.conf";
const LOW: &str = "net.core.rmem_max=512\nnet.core.wmem_max=512\n";
const RAISED: &str = "net.core.rmem_max=4096\nnet.core.wmem_max=4096\n";

const CASES: [Case; 3] = [
    (
        "later sysctl.d file lowers the buffers",
        &[HIGH, (OVERRIDE, LOW)],
        false,
    ),
    (
        "effective persisted value satisfies the requirement",
        &[HIGH, (OVERRIDE, RAISED)],
        true,
    ),
    (
        "sysctl.conf is the final assignment",
        &[HIGH, (OVERRIDE, RAISED), ("etc/sysctl.conf", LOW)],
        false,
    ),
];

#[test]
fn uses_last_persisted_assignment() {
    let h = Harness::new();
    for (name, files, ok) in CASES {
        let root = h.temp_dir();
        for (rel, content) in files {
            write(root.join(rel), content);
        }
        let out = h.bash(
            &Cmd::new(r#"bash "$SCRIPTTEST_ROOT/scripts/deploy/lib/require-quic-udp-buffer.sh" 1024 fixture-host"#)
                .env("AP_SYSCTL_ROOT", &root),
        );
        if ok {
            succeeds(name, &out);
        } else {
            fails(name, &out);
        }
    }
}
