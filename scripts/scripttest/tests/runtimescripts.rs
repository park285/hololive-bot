#[cfg(test)]
mod set_iris_base_url {
    use hololive_scripttest::{Cmd, Harness, perm, read, succeeds};

    #[test]
    fn writes_owner_only_file_without_leaking() {
        const SECRET_URL: &str = "https://user:secret@iris.internal.example/path?token=abc";
        let h = Harness::new();
        let dir = h.temp_dir().join("runtime-config");
        let out = h.bash(
            &Cmd::new(r#""$SCRIPTTEST_ROOT/scripts/runtime/set-iris-base-url.sh" "$1""#)
                .arg(SECRET_URL)
                .env("RUNTIME_CONFIG_DIR", &dir)
                .env("IRIS_TRANSPORT", "h3"),
        );
        succeeds("set-iris-base-url", &out);
        for leaked in [SECRET_URL, "user:secret", "token=abc"] {
            assert!(
                !out.stdout.contains(leaked),
                "stdout leaked {leaked:?}: {}",
                out.stdout
            );
        }
        let target = dir.join("iris_base_url");
        let mode = perm(&target);
        assert!(
            mode == 0o600 || mode == 0o400,
            "iris_base_url mode = {mode:o}, want 600 or 400"
        );
        assert_eq!(read(&target).trim_end_matches('\n'), SECRET_URL);
    }
}
