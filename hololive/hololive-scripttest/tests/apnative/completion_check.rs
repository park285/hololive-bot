use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, Output, executable, fails, path, read, succeeds, write};

use super::ap_host::OSAKA_CONF;

const COMPLETION_FAKE_SSH: &str = r#"remote_cmd="${@: -1}"
if [[ "$remote_cmd" == sudo\ -n\ python3\ -\ verify-native\ * ]]; then
  cat >/dev/null
  exit 0
fi
[[ "$remote_cmd" == bash\ -s\ --* ]] || { echo "unexpected ssh command: $remote_cmd" >&2; exit 99; }
args="${remote_cmd#bash -s --}"
eval "set -- $args"
PATH="$FAKE_REMOTE_BIN:$PATH" bash -s -- "$@"
"#;

const COMPLETION_FAKE_SUDO: &str = r#"args=()
while (($# > 0)); do
  case "$1" in
    -n) shift ;;
    -u) shift 2 ;;
    *) args+=("$1"); shift ;;
  esac
done
set -- "${args[@]}"
case "${1:-}" in
  test|grep) exit 0 ;;
  cat)
    [[ "$2" == /opt/hololive-bot/collector/current/rollback-contract/po-unit-presence ]] || exit 1
    printf 'absent\n'
    ;;
  env)
    shift
    while (($# > 0)); do case "$1" in *=*) shift ;; *) break ;; esac; done
    if [[ "${1:-}" == */bin/healthcheck ]]; then
      if [[ " $* " == *" --body "* ]]; then
        printf '{"status":"ready","helper":"ok","first_success":%s,"handoff_status":"%s","handoff_processed":true,"due_jobs":0,"pending_queue":0,"version":"test"}\n' \
          "${MOCK_FIRST_SUCCESS:-true}" "${MOCK_HANDOFF_STATUS:-PROCESSED}"
      fi
      exit 0
    fi
    exec "$@"
    ;;
  *) exec "$@" ;;
esac
"#;

const COMPLETION_FAKE_SYSTEMCTL: &str = r#"if [[ "${1:-}" == is-active ]]; then exit 0; fi
[[ "${1:-}" == show ]] || exit 1
prop=""
for arg in "$@"; do
  case "$arg" in ActiveState|SubState|NRestarts|ActiveEnterTimestamp|EnvironmentFiles|LoadState) prop="$arg" ;; esac
done
case "$prop" in
  ActiveState) echo active ;;
  LoadState) echo not-found ;;
  SubState) echo running ;;
  NRestarts) echo 0 ;;
  ActiveEnterTimestamp) echo "Tue 2026-06-30 08:14:12 UTC" ;;
  EnvironmentFiles) echo "${MOCK_ENVIRONMENT_FILES:-/etc/stack-secrets/hololive-bot/collector.env /etc/hololive-bot/collector-host.env}" ;;
  *) exit 1 ;;
esac
"#;

const COMPLETION_FAKE_JOURNAL: &str = r#"[[ "${MOCK_JOURNAL_FAILURE:-false}" != true ]] || exit 1
cat <<'LOG'
Jun 30 08:14:13 host collector-wrapper[1]: 2026-06-30T08:14:13Z INF logging/log.go:44 ingestion runtime configured active_active_enabled=true
Jun 30 08:14:13 host collector-wrapper[1]: 2026-06-30T08:14:13Z INF cache/service_connection.go:63 Cache store connected
Jun 30 08:14:13 host collector-wrapper[1]: 2026-06-30T08:14:13Z INF dbx/client.go:199 postgres_pool_connected
LOG
"#;

const COMPLETION_QUIC_BUFFER: &str = r#"required="${1:?required}"
host_name="${2:?host}"
[[ "$required" == 7500000 ]]
echo "AP QUIC UDP buffers ok on ${host_name}: runtime rmem=7500000 wmem=7500000; persisted rmem=7500000 wmem=7500000"
"#;

const COMPLETION_LIBS: [&str; 8] = [
    "ap-completion-check.sh",
    "lib/ap-host.sh",
    "lib/youtubejs-node-version.sh",
    "lib/ap-collector-readiness.sh",
    "lib/ap-host-native-po.sh",
    "lib/worker-profile-pair.py",
    "lib/collector-slots.sh",
    "lib/collector-slots.tsv",
];

const FAKE_SLEEP: &str = concat!(r#"printf '%s\n' "$*" >> "$FAKE_DELAY_LOG""#, "\n");

const FAKE_NODE: &str = "[[ \"${1:-}\" == --version ]] || exit 1\necho v26.12.1\n";

const READY_PAYLOAD: &str = r#"{"status":"ready","helper":"ok","first_success":true,"handoff_status":"PROCESSED","handoff_processed":true,"pending_queue":0}"#;

struct CompletionFixture {
    root: PathBuf,
    bin: PathBuf,
}

fn copy_repo_file(rel: &str, dst: &Path) {
    write(dst, read(path(rel)));
    if Path::new(rel).extension().is_some_and(|ext| ext == "sh") {
        fs::set_permissions(dst, fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|e| panic!("chmod {}: {e}", dst.display()));
    }
}

impl CompletionFixture {
    fn new(h: &Harness) -> Self {
        let dir = h.temp_dir();
        let f = Self {
            root: dir.join("repo"),
            bin: dir.join("bin"),
        };
        for rel in COMPLETION_LIBS {
            copy_repo_file(
                &format!("scripts/deploy/{rel}"),
                &f.root.join("scripts/deploy").join(rel),
            );
        }
        executable(
            f.root.join("scripts/deploy/lib/require-quic-udp-buffer.sh"),
            COMPLETION_QUIC_BUFFER,
        );
        write(f.root.join("KR.key"), "");
        write(
            f.root.join("scripts/deploy/ap-hosts/osaka.conf"),
            OSAKA_CONF
                .replace("unreachable.invalid", "mock-host")
                .replace("ap-osaka", "mock-host"),
        );
        for (name, body) in [
            ("sleep", FAKE_SLEEP),
            ("node", FAKE_NODE),
            ("ssh", COMPLETION_FAKE_SSH),
            ("sudo", COMPLETION_FAKE_SUDO),
            ("systemctl", COMPLETION_FAKE_SYSTEMCTL),
            ("journalctl", COMPLETION_FAKE_JOURNAL),
        ] {
            executable(f.bin.join(name), body);
        }
        f
    }

    fn check(&self, h: &Harness, env: &[&str]) -> Output {
        h.bash(
            &Cmd::new(r#"exec "$REPO_ROOT/scripts/deploy/ap-completion-check.sh" osaka"#)
                .env("FAKE_REMOTE_BIN", &self.bin)
                .env("REPO_ROOT", &self.root)
                .env("SSH_KEY", self.root.join("KR.key"))
                .env("PO_EXPECTED_PRESENCE", "absent")
                .env("FAKE_DELAY_LOG", self.root.join("delays"))
                .env("CHANGE_STARTED_AT", "2026-06-30T08:13:49Z")
                .envs(env.iter().copied())
                .bin(&self.bin),
        )
    }
}

#[test]
fn completion_check_accepts_a_ready_collector() {
    let h = Harness::new();
    let r = CompletionFixture::new(&h).check(&h, &[]);
    succeeds("ready collector with issuer-absent rollback", &r);
    assert!(
        r.stdout.contains("collector AP completion check passed"),
        "completion check did not report success:\n{r}"
    );
}

#[test]
fn completion_check_rejects_incomplete_cutovers() {
    let h = Harness::new();
    let f = CompletionFixture::new(&h);
    for (name, env) in [
        ("expected issuer missing", "PO_EXPECTED_PRESENCE=present"),
        ("first success pending", "MOCK_FIRST_SUCCESS=false"),
        ("API handoff pending", "MOCK_HANDOFF_STATUS=PENDING"),
        (
            "shared compose env loaded",
            "MOCK_ENVIRONMENT_FILES=/etc/stack-secrets/hololive-bot/ap-compose.env /etc/stack-secrets/hololive-bot/collector.env /etc/hololive-bot/collector-host.env",
        ),
        ("journal unreadable", "MOCK_JOURNAL_FAILURE=true"),
    ] {
        fails(name, &f.check(&h, &[env]));
    }
}

fn readiness(h: &Harness, script: &str, args: &[&str]) -> Output {
    h.bash(
        &Cmd::new(
            [
                r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-collector-readiness.sh""#,
                "\n",
                script,
            ]
            .concat(),
        )
        .args(args)
        .env("ATTEMPTS", h.temp_dir().join("attempts")),
    )
}

#[test]
fn collector_readiness_poll_retries_until_ready() {
    let h = Harness::new();
    let r = readiness(
        &h,
        r#"probe() {
  local attempt=0
  [[ ! -r "$ATTEMPTS" ]] || attempt="$(cat "$ATTEMPTS")"
  attempt=$((attempt + 1))
  printf '%s\n' "$attempt" >"$ATTEMPTS"
  if ((attempt == 1)); then printf '%s\n' '{"status":"not_ready","dependency":"postgres_queue"}'; else printf '%s\n' "$1"; fi
}
collector_readiness_poll 2 0 probe "$1"
"#,
        &[READY_PAYLOAD],
    );
    succeeds("poll", &r);
    assert_eq!(
        r.stdout.trim(),
        READY_PAYLOAD,
        "poll returned {:?}, want the ready payload",
        r.stdout
    );
}

#[test]
fn collector_readiness_rejects_malformed_payloads() {
    let h = Harness::new();
    for payload in [
        "not-json",
        r#"{"status":"ready" "helper":"ok","first_success":true,"handoff_status":"PROCESSED","pending_queue":0}"#,
        r#"{"status":"ready","helper":"ok","first_success":true,"handoff_status":"PROCESSED"}"#,
        r#"{"status":"ready","helper":"ok","first_success":true,"handoff_status":"PROCESSED","pending_queue":}"#,
        r#"{"status":"ready","helper":"ok","first_success":true,"handoff_status":"PROCESSED","pending_queue":0}"#,
    ] {
        fails(
            payload,
            &readiness(&h, r#"collector_readiness_validate "$1""#, &[payload]),
        );
    }
}
