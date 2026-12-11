use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, Output, exists, fails, read, succeeds, write};

use super::cutover::{CutoverEnv, NORMAL_MODE, in_parallel};
use super::cutover_fixture::{CUTOVER_HOST_CHECK, CUTOVER_HOST_VERIFY_PY};

const LEAF_HEALTHCHECK_TRUST: &str =
    "HEALTHCHECK_CA_CERT_FILE=/etc/stack-secrets/hololive-bot/certs/hololive-h3.crt\n";
const CA_HEALTHCHECK_TRUST: &str =
    "HEALTHCHECK_CA_CERT_FILE=/etc/stack-secrets/hololive-bot/certs/iris-ca.pem\n";
const PRIOR_POOL_MAX: &str = "POSTGRES_POOL_MAX_CONNS=6\n";
const POLICY_POOL_MAX: &str = "POSTGRES_POOL_MAX_CONNS=5\n";

const HOST_BASELINE_FILES: [(&str, &str); 3] = [
    ("hololive-bot", "native_logrotate_body"),
    (
        "99-hololive-quic-udp-buffer.conf",
        "native_udp_body 7500000",
    ),
    ("99-hololive-swap.conf", "native_swap_body"),
];

const HOST_FAULTS: [&str; 11] = [
    "runtime",
    "inactive",
    "signature",
    "directory",
    "swap-mode",
    "swap-size",
    "fstab-link",
    "fstab-duplicate",
    "fstab-options",
    "unit-owner",
    "user",
];

fn host_check(h: &Harness, e: &CutoverEnv, dir: &Path, fault: &str) -> Output {
    h.bash(
        &Cmd::new(CUTOVER_HOST_CHECK)
            .arg(&e.helper)
            .arg(dir)
            .env("FAULT", fault),
    )
}

fn write_host_baseline(h: &Harness, e: &CutoverEnv) -> PathBuf {
    let dir = h.temp_dir();
    write(dir.join("verify.py"), CUTOVER_HOST_VERIFY_PY);
    for (name, body) in HOST_BASELINE_FILES {
        let r = h.bash(&Cmd::new([r#". "$1"; "#, body].concat()).arg(&e.helper));
        succeeds(body, &r);
        write(dir.join(name), r.stdout);
    }
    dir
}

#[test]
fn existing_host_check_rejects_drift() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let dir = write_host_baseline(&h, &e);
    succeeds("baseline host", &host_check(&h, &e, &dir, NORMAL_MODE));

    for (name, _) in HOST_BASELINE_FILES {
        let path = dir.join(name);
        let saved = read(&path);
        let drifted = format!("{saved}\n");
        write(&path, &drifted);
        fails(
            &format!("{name} drift"),
            &host_check(&h, &e, &dir, NORMAL_MODE),
        );
        assert_eq!(read(&path), drifted, "the host check rewrote {name}");
        write(&path, saved);
    }
    for fault in HOST_FAULTS {
        fails(fault, &host_check(&h, &e, &dir, fault));
    }
    assert!(
        !exists(dir.join("unexpected-command")),
        "the host check ran an unexpected privileged command"
    );
}

fn ctime_ns(path: &Path) -> i128 {
    let meta = fs::metadata(path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
    i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec())
}

fn stat_identity(path: &Path) -> (u32, u32, u32, i128) {
    let meta = fs::metadata(path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
    (
        meta.mode(),
        meta.uid(),
        meta.gid(),
        i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
    )
}

fn sha256_hex(h: &Harness, data: &str) -> String {
    let r = h.bash(&Cmd::new("sha256sum").stdin(data));
    succeeds("sha256sum", &r);
    r.stdout
        .split_whitespace()
        .next()
        .expect("sha256sum prints a digest")
        .to_owned()
}

const SET_FIXTURE_XATTR: &str = r#"python3 -I -c 'import os, sys; os.setxattr(sys.argv[1], "user.native-fixture", b"kept")' "$1""#;

const GET_FIXTURE_XATTR: &str = r#"python3 -I -c 'import os, sys; sys.stdout.write(os.getxattr(sys.argv[1], "user.native-fixture").decode())' "$1""#;

#[derive(Clone, Copy)]
struct PinCase {
    field: &'static str,
    name: &'static str,
    key: &'static str,
    tail: &'static str,
}

struct ReleasePinFixture {
    helper: PathBuf,
    case: PinCase,
    live: PathBuf,
    old: PathBuf,
    next: PathBuf,
    prior: String,
    candidate: String,
}

impl ReleasePinFixture {
    fn new(h: &Harness, helper: &Path, case: PinCase) -> Self {
        let dir = h.temp_dir();
        let old = dir.join("old");
        let next = dir.join("new-longer-id");
        let (old_text, next_text) = (old.display().to_string(), next.display().to_string());
        let prior = format!(
            "BEFORE=yes\n{LEAF_HEALTHCHECK_TRUST}{PRIOR_POOL_MAX}{}{old_text}{}\nAFTER=no",
            case.key, case.tail
        );
        let mut candidate = prior.replace(&old_text, &next_text);
        if case.field == "profile" {
            candidate = candidate
                .replacen(LEAF_HEALTHCHECK_TRUST, CA_HEALTHCHECK_TRUST, 1)
                .replacen(PRIOR_POOL_MAX, POLICY_POOL_MAX, 1);
        }
        let f = Self {
            helper: helper.to_owned(),
            case,
            live: dir.join(case.name),
            old,
            next,
            prior,
            candidate,
        };
        f.install(h);
        f
    }

    fn install(&self, h: &Harness) {
        write(self.old.join(self.case.name), &self.prior);
        write(self.next.join(self.case.name), &self.candidate);
        write(&self.live, &self.prior);
        let mode = if self.case.field == "profile" {
            0o640
        } else {
            0o644
        };
        fs::set_permissions(&self.live, fs::Permissions::from_mode(mode)).expect("chmod");
        succeeds(
            "setxattr",
            &h.bash(&Cmd::new(SET_FIXTURE_XATTR).arg(&self.live)),
        );
    }

    fn pin(&self, h: &Harness, action: &str, expected: &str) -> i32 {
        h.bash(
            &Cmd::new(r#". "$1"; shift; sudo() { shift; "$@"; }; native_release_pin "$@""#)
                .arg(&self.helper)
                .args([action, self.case.field])
                .args([&self.live, &self.old, &self.next])
                .arg(sha256_hex(h, expected)),
        )
        .exit_code
    }

    fn unpinned_candidates(&self) -> Vec<String> {
        let candidate = &self.candidate;
        let mut bads = vec![
            format!("{candidate}\n"),
            format!("{candidate}\n{}other", self.case.key),
            candidate.replacen("BEFORE=yes", "BEFORE=no", 1),
        ];
        if self.case.field == "profile" {
            bads.push(self.prior.replace(
                &self.old.display().to_string(),
                &self.next.display().to_string(),
            ));
            bads.push(candidate.replacen(CA_HEALTHCHECK_TRUST, LEAF_HEALTHCHECK_TRUST, 1));
            bads.push(candidate.replacen(POLICY_POOL_MAX, PRIOR_POOL_MAX, 1));
            bads.push(candidate.replacen(POLICY_POOL_MAX, "POSTGRES_POOL_MAX_CONNS=4\n", 1));
        }
        bads
    }

    fn require_rejects_unpinned(&self, h: &Harness) {
        let before = ctime_ns(&self.live);
        assert!(
            self.pin(h, "check", &self.candidate) == 0 && ctime_ns(&self.live) == before,
            "{}: check must accept the pinned candidate without touching the live file",
            self.case.field
        );
        for bad in self.unpinned_candidates() {
            write(self.next.join(self.case.name), &bad);
            assert!(
                self.pin(h, "apply", &bad) != 0
                    && self.pin(h, "apply", &self.candidate) != 0
                    && ctime_ns(&self.live) == before
                    && read(&self.live) == self.prior,
                "{}: an unpinned candidate was applied: {bad:?}",
                self.case.field
            );
        }
        write(self.next.join(self.case.name), &self.candidate);
        write(&self.live, format!("{}\n", self.prior));
        assert!(
            ["check", "apply", "restore"]
                .iter()
                .all(|action| self.pin(h, action, &self.candidate) != 0),
            "{}: a drifted live file must refuse every pin action",
            self.case.field
        );
        write(&self.live, &self.prior);
    }

    fn require_in_place_rewrite(&self, h: &Harness, action: &str, identity: (u32, u32, u32, i128)) {
        let want = if action == "restore" {
            &self.prior
        } else {
            &self.candidate
        };
        assert!(
            self.pin(h, action, &self.candidate) == 0 && read(&self.live) == *want,
            "{}: {action} did not produce the pinned contents",
            self.case.field
        );
        assert_eq!(
            stat_identity(&self.live),
            identity,
            "{}: {action} changed mode, owner or mtime",
            self.case.field
        );
        let xattr = h.bash(&Cmd::new(GET_FIXTURE_XATTR).arg(&self.live));
        assert!(
            xattr.ok() && xattr.stdout == "kept",
            "{}: {action} dropped extended attributes: {xattr}",
            self.case.field
        );
    }
}

const PIN_CASES: [PinCase; 2] = [
    PinCase {
        field: "profile",
        name: "collector-host.env",
        key: "STACK_WORKER_PROFILE_FILE=",
        tail: "/worker-profile.json",
    },
    PinCase {
        field: "issuer",
        name: "issuer.service",
        key: "RootDirectory=",
        tail: "/po-sandbox/rootfs",
    },
];

#[test]
fn release_pin_rewrites_only_the_release_path() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(&PIN_CASES, |case| {
        let f = ReleasePinFixture::new(&h, &e.helper, *case);
        f.require_rejects_unpinned(&h);
        let identity = stat_identity(&f.live);
        f.require_in_place_rewrite(&h, "apply", identity);
        f.require_in_place_rewrite(&h, "restore", identity);
        let unchanged = ctime_ns(&f.live);
        assert!(
            f.pin(&h, "restore", &f.candidate) == 0 && ctime_ns(&f.live) == unchanged,
            "{}: restoring an already restored file must be a no-op",
            case.field
        );
    });
}

#[test]
fn post_cutover_log_check_treats_grep_errors_as_failures() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let prefix = [
        e.log_check.as_str(),
        "\nunit=test.service change_started_at=2026-10-03T00:00:00Z\nnative_journal() { printf 'ordinary startup\\n'; }\n",
    ]
    .concat();
    for code in 0..3 {
        let r = h.bash(
            &Cmd::new(
                [
                    prefix.as_str(),
                    r#"grep() { return "$LOG_STATUS"; }"#,
                    "\nnative_post_cutover_log_check\n",
                ]
                .concat(),
            )
            .env("LOG_STATUS", code.to_string()),
        );
        assert_eq!(r.exit_code == 0, code == 1, "grep status {code}: {r}");
    }

    let r = h.bash(&Cmd::new(
        [
            prefix.as_str(),
            "grep_count=0\ngrep() { grep_count=$((grep_count + 1)); if (( grep_count == 1 )); then return 1; else return 2; fi; }\nnative_post_cutover_log_check\n",
        ]
        .concat(),
    ));
    assert_eq!(
        r.exit_code, 2,
        "a failing second grep must surface its status: {r}"
    );
}

#[test]
fn issuer_restore_stops_at_an_interrupted_disable() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let dir = h.temp_dir();
    let r = h.bash(
        &Cmd::new(
            [
                e.slot_preamble.as_str(),
                r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-host-native-po.sh"
sudo() { if [[ "$2" == systemctl ]]; then return 143; fi; touch "$1/restore-past-signal"; }
po_restore_previous ""
"#,
            ]
            .concat(),
        )
        .arg(&dir),
    );
    assert!(
        r.exit_code == 143 && !exists(dir.join("restore-past-signal")),
        "an interrupted disable must stop restoration: {r}"
    );
}
