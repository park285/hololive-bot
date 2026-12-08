use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;

use hololive_scripttest::{Cmd, Harness, Output, exists, path};

use super::cutover::in_parallel;
use super::cutover_window::list_dir;

const DISARM_FIXTURE: &str = r#"
set -euo pipefail
slot_root="$CASE/slot"
sudo() { [[ "$1" != -n ]] || shift; "$@"; }
. "$CUTOVER_LIB"
mkdir -p "$CASE/system/issuer.service.d" "$CASE/system/collector.service.d" "$slot_root/releases/failed/native-observation/policy"
printf '[Unit]\n' > "$CASE/system/issuer.service.d/90-native-window-permanent.conf"
ln -sT "$slot_root/releases/failed/native-observation/policy/issuer.service.conf" \
  "$CASE/system/issuer.service.d/90-native-window-34ccfaf0-6412-43ea-9727-45acfcc0c9d7.conf"
"#;

const DISARM_FAILED_WINDOW: &str = "native_disarm_failed_window \"$CASE/system\" \"$slot_root/releases\" issuer.socket issuer.service collector.service\n";

const FOREIGN_WINDOW_DROP_IN: &str =
    "system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf";

fn disarm(h: &Harness, extra: &str) -> (PathBuf, Output) {
    let dir = h.temp_dir().join("case");
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .unwrap_or_else(|e| panic!("create case: {e}"));
    let script = [DISARM_FIXTURE, extra, DISARM_FAILED_WINDOW].concat();
    let out = h.bash(&Cmd::new(script).env("CASE", &dir).env(
        "CUTOVER_LIB",
        path("scripts/deploy/lib/ap-host-native-cutover.sh"),
    ));
    (dir, out)
}

#[test]
fn rollback_disarms_the_window_of_a_failed_apply() {
    let h = Harness::new();
    let (dir, r) = disarm(&h, "");
    assert_eq!(r.exit_code, 0, "{r}");
    let entries = list_dir(&dir.join("system").join("issuer.service.d"));
    assert!(
        entries == ["90-native-window-permanent.conf"],
        "issuer drop-ins after disarm: {entries:?}"
    );
    assert!(
        r.stdout.contains("disarmed failed window drop-in"),
        "disarm must report what it removed: {r}"
    );
}

#[test]
fn rollback_refuses_a_window_link_outside_a_release_policy() {
    let h = Harness::new();
    in_parallel(
        &[
            (
                "foreign-target",
                r#"ln -sT /etc/passwd "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
"#,
            ),
            (
                "other-unit-policy",
                r#"ln -sT "$slot_root/releases/failed/native-observation/policy/issuer.service.conf" "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
"#,
            ),
            (
                "regular-file",
                r#"printf '[Unit]\n' > "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
"#,
            ),
        ],
        |&(name, extra)| {
            let (dir, r) = disarm(&h, extra);
            assert_ne!(
                r.exit_code, 0,
                "{name}: an unexpected window drop-in must stop the rollback: {r}"
            );
            assert!(
                exists(dir.join(FOREIGN_WINDOW_DROP_IN)),
                "{name}: a refused drop-in must be kept as evidence"
            );
        },
    );
}
