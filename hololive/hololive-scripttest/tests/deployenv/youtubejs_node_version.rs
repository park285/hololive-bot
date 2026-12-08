use hololive_scripttest::{Cmd, Harness};

#[test]
fn node_version_support() {
    let h = Harness::new();
    for (version, supported) in [
        ("v26.12.1", true),
        ("v26.13.0", true),
        ("v26.99.1", true),
        ("v22.22.2", false),
        ("v23.0.0", false),
        ("v24.22.0", false),
        ("v25.9.0", false),
        ("v26.11.9", false),
        ("v26.12.0", false),
        ("v27.1.0", false),
        ("latest", false),
        ("", false),
    ] {
        let out = h.bash(
            &Cmd::new(r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/youtubejs-node-version.sh"; node_version_supported "$1""#)
                .arg(version),
        );
        assert_eq!(out.ok(), supported, "node_version_supported({version:?})");
    }
}
