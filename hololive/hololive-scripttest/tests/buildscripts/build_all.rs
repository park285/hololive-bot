use std::path::PathBuf;

use hololive_scripttest::{
    Cmd, Harness, Output, executable, fails, path, read, remove, succeeds, write,
};

const FAKE_PODMAN: &str = r#"set -euo pipefail
printf '%s\n' "$*" >> "$FAKE_PODMAN_LOG"
case "$1" in
  build)
    ctx="${*: -1}"
    printf '%s\n' "$ctx" > "$FAKE_PODMAN_STATE/context.dir"
    (cd "$ctx" && find . -type f | sort) > "$FAKE_PODMAN_STATE/context.list"
    tag='' revision=''
    while (($#)); do
      case "$1" in
        --tag) tag="$2"; shift ;;
        --label) [[ "$2" != org.opencontainers.image.revision=* ]] || revision="${2#*=}"; shift ;;
        --build-arg) shift ;;
      esac
      shift
    done
    printf '%s\n' "${FAKE_LABEL:-$revision}" > "$FAKE_PODMAN_STATE/${tag//[\/:]/_}"
    ;;
  image)
    [[ "$2" == inspect ]] || exit 2
    ref="${*: -1}"
    cat "$FAKE_PODMAN_STATE/${ref//[\/:]/_}"
    ;;
  info) printf 'amd64\n' ;;
  pull) printf 'sha256:fixture-nginx\n' ;;
  run) printf 'nginx version: nginx/1.31.11\n' >&2 ;;
  *) exit 2 ;;
esac
"#;

const GIT_FIXTURE: &str = r"git init -q
git add -A
git -c user.name=fixture -c user.email=fixture@example.invalid commit -qm fixture
git rev-parse HEAD";

const BUILD_ALL: &str = r#"exec ./build-all.sh --no-bump --skip-local-ci "$@""#;

struct BuildFixture {
    repo: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    state: PathBuf,
    head: String,
}

impl BuildFixture {
    fn new(h: &Harness) -> Self {
        let tmp = h.temp_dir();
        let repo = tmp.join("repo");
        let bin = tmp.join("bin");
        let state = tmp.join("images");
        let build_all = read(path("build-all.sh"));
        executable(
            repo.join("build-all.sh"),
            build_all
                .strip_prefix("#!/usr/bin/env bash\n")
                .unwrap_or(&build_all),
        );
        write(
            repo.join("scripts/deploy/lib/source-revision.sh"),
            read(path("scripts/deploy/lib/source-revision.sh")),
        );
        write(
            repo.join("scripts/deploy/lib/nginx-image.sh"),
            read(path("scripts/deploy/lib/nginx-image.sh")),
        );
        write(repo.join("hololive/hololive-api/VERSION"), "1.2.3\n");
        write(
            repo.join("hololive/hololive-alarm-worker/VERSION"),
            "1.2.4\n",
        );
        write(state.join(".keep"), "");
        executable(bin.join("podman"), FAKE_PODMAN);

        let r = h.bash(&Cmd::new(GIT_FIXTURE).dir(&repo));
        succeeds("git fixture", &r);
        Self {
            log: tmp.join("podman.log"),
            head: r.stdout.trim().to_owned(),
            repo,
            bin,
            state,
        }
    }

    fn build(&self, h: &Harness, label: &str, targets: &[&str]) -> (Output, Vec<String>) {
        write(&self.log, "");
        let mut cmd = Cmd::new(BUILD_ALL)
            .dir(&self.repo)
            .args(targets)
            .env("FAKE_PODMAN_LOG", &self.log)
            .env("FAKE_PODMAN_STATE", &self.state)
            .env("HOLOLIVE_BUILD_PLATFORM", "")
            .bin(&self.bin);
        if !label.is_empty() {
            cmd = cmd.env("FAKE_LABEL", label);
        }
        let r = h.bash(&cmd);
        let log = read(&self.log);
        let calls = match log.trim_end_matches('\n') {
            "" => Vec::new(),
            trimmed => trimmed.split('\n').map(str::to_owned).collect(),
        };
        (r, calls)
    }
}

fn with_prefix<'a>(calls: &'a [String], prefix: &str) -> Vec<&'a str> {
    calls
        .iter()
        .map(String::as_str)
        .filter(|c| c.starts_with(prefix))
        .collect()
}

fn require_paired_build(f: &BuildFixture, calls: &[String], builds: &[&str], image: &str) {
    let tag = format!("--tag {image} ");
    let line = builds
        .iter()
        .rev()
        .find(|b| b.contains(&tag))
        .copied()
        .unwrap_or_default();
    for want in [
        "--format docker ".to_owned(),
        format!("--build-arg REVISION={} ", f.head),
        "--build-arg VERSION=1.2.3 ".to_owned(),
    ] {
        assert!(
            line.contains(&want),
            "build of {image} lacks {want:?}: {line:?}"
        );
    }
    let inspect = format!(
        "image inspect --format {{{{index .Config.Labels \"org.opencontainers.image.revision\"}}}} {image}"
    );
    let joined = format!("\n{}\n", calls.join("\n"));
    assert!(
        joined.contains(&format!("\n{inspect}\n")),
        "revision label of {image} was not verified; calls: {calls:?}"
    );
}

#[test]
fn collector_build_pairs_issuer_and_verifies_revisions() {
    let h = Harness::new();
    let f = BuildFixture::new(&h);
    let (r, calls) = f.build(&h, "", &["collector"]);
    succeeds("collector build", &r);

    let builds = with_prefix(&calls, "build ");
    assert_eq!(
        builds.len(),
        2,
        "collector build ran {} podman builds, want 2 (collector and PO issuer): {builds:?}",
        builds.len()
    );
    for image in [
        "localhost/hololive-collector:prod",
        "localhost/hololive-youtube-po-sandbox:prod",
    ] {
        require_paired_build(&f, &calls, &builds, image);
    }
}

#[test]
fn build_rejects_mismatched_revision_label() {
    let h = Harness::new();
    let f = BuildFixture::new(&h);
    let (r, calls) = f.build(&h, &"0".repeat(40), &["hololive-alarm-worker"]);
    fails("label mismatch", &r);
    assert!(
        r.combined().contains("revision mismatch"),
        "label mismatch was not reported: {r}"
    );
    assert!(
        with_prefix(&calls, "build ")
            .join("\n")
            .contains("--build-arg VERSION=1.2.4 "),
        "alarm-worker did not build with its own VERSION: {calls:?}"
    );
}

#[test]
fn dirty_worktree_builds_with_unknown_revision() {
    let h = Harness::new();
    let f = BuildFixture::new(&h);
    write(f.repo.join("untracked"), "");
    let (r, calls) = f.build(&h, "", &["hololive-api"]);
    succeeds("dirty build", &r);
    assert!(
        with_prefix(&calls, "build ")
            .join("\n")
            .contains("--build-arg REVISION=unknown "),
        "dirty worktree claimed a source revision: {calls:?}"
    );
    let inspects = with_prefix(&calls, "image inspect");
    assert!(
        inspects.is_empty(),
        "dirty build verified an unknown revision: {inspects:?}"
    );
}

struct RefusalCase {
    name: &'static str,
    version: Option<&'static str>,
    targets: &'static [&'static str],
}

const REFUSAL_CASES: [RefusalCase; 6] = [
    RefusalCase {
        name: "no targets",
        version: None,
        targets: &[],
    },
    RefusalCase {
        name: "unknown target",
        version: None,
        targets: &["alarm-worker"],
    },
    RefusalCase {
        name: "empty runtime VERSION",
        version: Some(""),
        targets: &["hololive-api"],
    },
    RefusalCase {
        name: "non-numeric runtime VERSION",
        version: Some("dev"),
        targets: &["hololive-api"],
    },
    RefusalCase {
        name: "two-part runtime VERSION",
        version: Some("1.2"),
        targets: &["hololive-api"],
    },
    RefusalCase {
        name: "missing runtime VERSION",
        version: Some("-"),
        targets: &["hololive-api"],
    },
];

fn refuses_before_podman(h: &Harness, tc: &RefusalCase) {
    let f = BuildFixture::new(h);
    if let Some(version) = tc.version {
        let path = f.repo.join("hololive/hololive-alarm-worker/VERSION");
        if version == "-" {
            remove(&path);
        } else {
            write(&path, format!("{version}\n"));
        }
    }
    let (r, calls) = f.build(h, "", tc.targets);
    fails(tc.name, &r);
    assert!(calls.is_empty(), "{} invoked podman: {calls:?}", tc.name);
}

#[test]
fn build_refuses_before_invoking_podman() {
    let h = Harness::new();
    std::thread::scope(|scope| {
        for tc in &REFUSAL_CASES {
            let h = &h;
            scope.spawn(move || refuses_before_podman(h, tc));
        }
    });
}

#[test]
fn build_context_holds_only_repository_files() {
    let h = Harness::new();
    let f = BuildFixture::new(&h);
    write(f.repo.join(".git/info/exclude"), "host-mount/\n");
    write(f.repo.join("host-mount/cache/blob"), "");
    let (r, calls) = f.build(&h, "", &["hololive-api"]);
    succeeds("build", &r);

    let ctx = read(f.state.join("context.dir"));
    let ctx = ctx.trim();
    assert_ne!(
        PathBuf::from(ctx),
        f.repo,
        "build context is the checkout itself: {ctx:?}"
    );
    assert!(
        with_prefix(&calls, "build ")
            .join("\n")
            .contains(&format!("--build-arg REVISION={} ", f.head)),
        "ignored host content made the build lose its revision: {calls:?}"
    );

    let listing = format!("\n{}", read(f.state.join("context.list")));
    for want in [
        "./build-all.sh",
        "./hololive/hololive-api/VERSION",
        "./scripts/deploy/lib/source-revision.sh",
    ] {
        assert!(
            listing.contains(&format!("\n{want}\n")),
            "build context lacks {want}:{listing}"
        );
    }
    assert!(
        !listing.contains("host-mount"),
        "build context carries ignored checkout content:{listing}"
    );
}

#[test]
fn upstream_nginx_build_rejects_a_mismatched_binary_version() {
    let h = Harness::new();
    let fixture = BuildFixture::new(&h);
    let (valid, _) = fixture.build(&h, "", &["admin-dashboard-ingress"]);
    succeeds("verified nginx image", &valid);
    executable(
        fixture.bin.join("podman"),
        &FAKE_PODMAN.replace("nginx/1.31.11", "nginx/1.31.10"),
    );
    let (invalid, _) = fixture.build(&h, "", &["admin-dashboard-ingress"]);
    fails("mismatched nginx image", &invalid);
    assert!(
        invalid.stderr.contains("nginx image version mismatch"),
        "{}",
        invalid.stderr
    );
}

#[test]
fn upstream_nginx_verification_uses_the_pulled_platform() {
    let h = Harness::new();
    let fixture = BuildFixture::new(&h);
    let r = h.bash(
        &Cmd::new(BUILD_ALL)
            .dir(&fixture.repo)
            .arg("admin-dashboard-ingress")
            .env("FAKE_PODMAN_LOG", &fixture.log)
            .env("FAKE_PODMAN_STATE", &fixture.state)
            .env("HOLOLIVE_BUILD_PLATFORM", "linux/amd64")
            .bin(&fixture.bin),
    );
    succeeds("platform-specific nginx verification", &r);
    let calls = read(&fixture.log);
    assert!(
        calls.contains("pull --quiet --platform linux/amd64"),
        "{calls}"
    );
    assert!(calls.contains("run --platform linux/amd64"), "{calls}");
}
