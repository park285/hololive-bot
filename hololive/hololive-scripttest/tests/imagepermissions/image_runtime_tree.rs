use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, perm, succeeds};

const WALKER: &str = r#"
const fs = require("fs"), path = require("path");
const { R_OK, X_OK } = fs.constants;
const denied = [];
let files = 0;
(function walk(p) {
  const st = fs.lstatSync(p);
  if (st.isSymbolicLink()) return;
  if (st.isDirectory()) {
    try { fs.accessSync(p, R_OK | X_OK); } catch { denied.push(p + "/"); return; }
    for (const name of fs.readdirSync(p)) walk(path.join(p, name));
    return;
  }
  files++;
  try { fs.accessSync(p, R_OK); } catch { denied.push(p); }
})(process.argv[1]);
if (files === 0) { console.error("no files under " + process.argv[1]); process.exit(1); }
if (denied.length > 0) { console.error(denied.slice(0, 20).join("\n")); process.exit(1); }
"#;

const COLLECTOR: &str = "hololive/hololive-collector";
const ALARM: &str = "hololive/hololive-alarm-worker";

const UMASK_077_CHECKOUT: &str = r#"set -euo pipefail
checkout="$1"; shift
mkdir -p "$checkout"
git -C "$SCRIPTTEST_ROOT" ls-files -z -- "$@" | tar -C "$SCRIPTTEST_ROOT" --null -T - -cf - | (umask 077 && tar -xf - --no-same-permissions -C "$checkout")"#;

struct Stage {
    dockerfile: String,
    target: &'static str,
    tree: &'static str,
    user: &'static str,
}

fn checkout_paths() -> Vec<String> {
    [
        (COLLECTOR, "Dockerfile.po-sandbox"),
        (COLLECTOR, "Dockerfile.po-sandbox.dockerignore"),
        (COLLECTOR, "Dockerfile"),
        (COLLECTOR, "Dockerfile.dockerignore"),
        (ALARM, "Dockerfile"),
        (ALARM, "Dockerfile.dockerignore"),
        (COLLECTOR, "po-sandbox/package.json"),
        (COLLECTOR, "po-sandbox/package-lock.json"),
        (COLLECTOR, "po-sandbox/src"),
        (COLLECTOR, "youtubejs/package.json"),
        (COLLECTOR, "youtubejs/package-lock.json"),
        (COLLECTOR, "youtubejs/src"),
        (COLLECTOR, "eventgrade/server.mjs"),
        (ALARM, "xspaces/package.json"),
        (ALARM, "xspaces/package-lock.json"),
        (ALARM, "xspaces/src"),
    ]
    .iter()
    .map(|(base, rel)| format!("{base}/{rel}"))
    .collect()
}

fn umask_077_checkout(h: &Harness) -> PathBuf {
    let checkout = h.temp_dir().join("checkout");
    succeeds(
        "umask 077 checkout",
        &h.bash(
            &Cmd::new(UMASK_077_CHECKOUT)
                .arg(&checkout)
                .args(checkout_paths()),
        ),
    );
    let worker = checkout.join(COLLECTOR).join("po-sandbox/src/worker.mjs");
    let mode = perm(&worker);
    assert!(
        mode == 0o600,
        "fixture must reproduce a umask 077 checkout, worker.mjs mode = {mode:o}"
    );
    checkout
}

fn stages() -> [Stage; 4] {
    [
        Stage {
            dockerfile: format!("{COLLECTOR}/Dockerfile.po-sandbox"),
            target: "package-build",
            tree: "/app/po-sandbox",
            user: "65532:1000",
        },
        Stage {
            dockerfile: format!("{COLLECTOR}/Dockerfile"),
            target: "youtubejs-build",
            tree: "/app/youtubejs",
            user: "1000:1000",
        },
        Stage {
            dockerfile: format!("{COLLECTOR}/Dockerfile"),
            target: "eventgrade-build",
            tree: "/app/eventgrade",
            user: "1000:1000",
        },
        Stage {
            dockerfile: format!("{ALARM}/Dockerfile"),
            target: "xspaces-build",
            tree: "/app/xspaces",
            user: "1000:1000",
        },
    ]
}

fn build_and_walk(h: &Harness, checkout: &Path, stage: &Stage) {
    let label = format!("{} {}", stage.dockerfile, stage.target);
    let tag = format!(
        "localhost/hololive-umask-check-{}-{}",
        std::process::id(),
        stage.target
    );
    h.cleanup_bash(Cmd::new(r#"podman image rm -f "$1" >/dev/null"#).arg(&tag));
    succeeds(
        &format!("{label}: build"),
        &h.bash(
            &Cmd::new(r#"exec podman build --quiet --target "$1" --tag "$2" --file "$3" "$4""#)
                .arg(stage.target)
                .arg(&tag)
                .arg(checkout.join(&stage.dockerfile))
                .arg(checkout),
        ),
    );
    let out = h.bash(
        &Cmd::new(r#"exec podman run --rm --pull=never --network none --user "$1" --entrypoint /usr/local/bin/node "$2" -e "$3" "$4""#)
            .arg(stage.user)
            .arg(&tag)
            .arg(WALKER)
            .arg(stage.tree),
    );
    assert!(
        out.exit_code == 0,
        "{label}: {} is not readable by runtime user {} after a umask 077 checkout: {out}",
        stage.tree,
        stage.user
    );
}

#[test]
fn image_runtime_trees_readable_after_umask_077_checkout() {
    let remote = ["CONTAINER_HOST", "CONTAINER_CONNECTION"]
        .iter()
        .map(|key| std::env::var(key).unwrap_or_default())
        .collect::<String>();
    assert!(
        remote.is_empty(),
        "remote Podman connection configured; run this image build check against local rootless Podman on kapu"
    );
    let h = Harness::new();
    let rootless = h.bash(&Cmd::new(
        "podman info --format '{{.Host.Security.Rootless}}'",
    ));
    assert!(
        rootless.stdout.trim() == "true",
        "local rootless Podman unavailable; run this image build check on kapu: {rootless}"
    );
    let checkout = umask_077_checkout(&h);
    let stages = stages();
    std::thread::scope(|scope| {
        for stage in &stages {
            let (h, checkout) = (&h, &checkout);
            scope.spawn(move || build_and_walk(h, checkout, stage));
        }
    });
}
