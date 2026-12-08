use std::path::Path;

use hololive_scripttest::{Cmd, Harness, Output, succeeds};

const BUILD_ARTIFACT: &str = r#"exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-gnu --target-cpu x86-64"#;
const CHECK_ARTIFACT: &str = r#"exec sh "$SCRIPTTEST_ROOT/scripts/build/check-hololive-collector-artifact.sh" "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-gnu --target-cpu x86-64"#;
const UNSUPPORTED_TARGET_BUILD: &str = r#"exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-musl --target-cpu x86-64"#;
const INVALID_TARGET_CPU_BUILD: &str = r#"exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-gnu --target-cpu 'native;'"#;
const PREPARE_FIXTURE: &str = r#"set -euo pipefail
mkdir -p "$2/bin"
cp -L "$1/bin/hololive-collector" "$1/bin/healthcheck" "$2/bin/"
cp -L "$1/sha256sums.txt" "$1/manifest.json" "$2/"
"#;

const ALTERATIONS: [(&str, &str); 6] = [
    (
        "manifest identity mismatch",
        r#"jq '.source_revision = ("0" * 40)' "$1/manifest.json" >"$2/manifest.json""#,
    ),
    (
        "incorrect manifest version",
        r#"jq --arg wrong "$3-mismatch" '.version = $wrong' "$1/manifest.json" >"$2/manifest.json""#,
    ),
    (
        "incorrect manifest target cpu",
        r#"jq '.rust.target_cpu = "x86-64-v4"' "$1/manifest.json" >"$2/manifest.json""#,
    ),
    (
        "incorrect binary hash in manifest",
        r#"jq '.files["bin/hololive-collector"] = ("0" * 64)' "$1/manifest.json" >"$2/manifest.json""#,
    ),
    (
        "incorrect checksum file",
        r#"printf '%064d  %s\n' 0 bin/hololive-collector >"$2/sha256sums.txt""#,
    ),
    (
        "collector substituted for healthcheck with matching checksums",
        r#"cp "$2/bin/hololive-collector" "$2/bin/healthcheck"
jq '.files["bin/healthcheck"] = .files["bin/hololive-collector"]' "$1/manifest.json" >"$2/manifest.json"
(cd "$2" && sha256sum bin/hololive-collector bin/healthcheck >sha256sums.txt)"#,
    ),
];

fn git_head(h: &Harness, args: &[&str]) -> String {
    let out = h.bash(&Cmd::new(r#"git -C "$SCRIPTTEST_ROOT" rev-parse "$@""#).args(args));
    succeeds("git rev-parse", &out);
    out.stdout.trim().to_owned()
}

fn check(h: &Harness, script: &str, artifact: &Path, identity: [&str; 2]) -> Output {
    h.bash(
        &Cmd::new(script)
            .arg(artifact)
            .arg(identity[0])
            .arg(identity[1]),
    )
}

#[test]
fn collector_build_rejects_unsafe_inputs() {
    let h = Harness::new();
    let revision = git_head(&h, &["--verify", "HEAD^{commit}"]);
    let cases = [
        ("invalid revision", BUILD_ARTIFACT, "test", "not-a-revision"),
        (
            "unknown revision without opt-in",
            BUILD_ARTIFACT,
            "test",
            "unknown",
        ),
        (
            "unsafe version",
            BUILD_ARTIFACT,
            "bad version",
            revision.as_str(),
        ),
        (
            "unsupported target",
            UNSUPPORTED_TARGET_BUILD,
            "test",
            revision.as_str(),
        ),
        (
            "invalid target cpu",
            INVALID_TARGET_CPU_BUILD,
            "test",
            revision.as_str(),
        ),
    ];
    for (name, script, version, revision) in cases {
        let out = check(
            &h,
            script,
            &h.temp_dir().join("candidate"),
            [version, revision],
        );
        assert!(
            out.exit_code == 2,
            "{name}: exit = {}, want 2: {out}",
            out.exit_code
        );
    }
}

fn rejects_altered(h: &Harness, built: &Path, identity: [&str; 2], (name, alter): (&str, &str)) {
    let fixture = h.temp_dir();
    succeeds(
        &format!("prepare {name}"),
        &h.bash(
            &Cmd::new(format!("{PREPARE_FIXTURE}{alter}"))
                .arg(built)
                .arg(&fixture)
                .arg(identity[0]),
        ),
    );
    let out = check(h, CHECK_ARTIFACT, &fixture, identity);
    assert!(
        out.exit_code == 1,
        "{name}: exit = {}, want 1: {out}",
        out.exit_code
    );
    assert!(
        !name.contains("healthcheck")
            || out.combined().contains("bin/healthcheck package identity"),
        "{name}: substituted healthcheck was not identified: {out}"
    );
}

#[test]
fn collector_artifact_check_rejects_altered_artifacts() {
    let h = Harness::new();
    let revision = git_head(&h, &["--verify", "HEAD^{commit}"]);
    let version = git_head(&h, &["--short=12", "HEAD"]);
    let identity = [version.as_str(), revision.as_str()];
    let built = h.temp_dir();
    succeeds(
        "collector build",
        &check(&h, BUILD_ARTIFACT, &built, identity),
    );
    succeeds(
        "collector check",
        &check(&h, CHECK_ARTIFACT, &built, identity),
    );

    let mismatch = format!("{version}-mismatch");
    let out = check(&h, CHECK_ARTIFACT, &built, [&mismatch, &revision]);
    assert!(
        out.exit_code == 1,
        "artifact from a different release: exit = {}, want 1: {out}",
        out.exit_code
    );

    let out = check(
        &h,
        &format!("{CHECK_ARTIFACT} --glibc-max 2.17"),
        &built,
        identity,
    );
    assert!(
        out.exit_code == 1,
        "host glibc older than the binary needs: exit = {}, want 1: {out}",
        out.exit_code
    );

    for alteration in ALTERATIONS {
        rejects_altered(&h, &built, identity, alteration);
    }
}
