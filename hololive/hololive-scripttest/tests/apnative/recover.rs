use hololive_scripttest::{Harness, exists, read};

use super::cutover::{CutoverEnv, NORMAL_MODE, in_parallel};
use super::cutover_fixture::CUTOVER_APPLY_ORIGIN;
use super::cutover_window::{list_dir, require_permanent_drop_ins, require_serving_issuer};

const RECOVER_FAILED_WINDOW_STEPS: &str = r#"
native_apply_before_stop
mkdir -p "$release_dir/po-sandbox"; printf '%s\n' "$EXPECTED_REVISION" > "$release_dir/po-sandbox/revision"
touch "$unit_file"
po_unit_file="$PWD/system/$po_service"; printf 'RootDirectory=%s/po-sandbox/rootfs\n' "$release_dir" > "$po_unit_file"
for f in "$host_env" "$unit_file" "$po_unit_file" "$po_socket_file"; do cp "$f" "$release_dir/${f##*/}"; done
ln -sfn "$release_dir" "$current_link"; ln -sfn "$old_target" "$previous_link"
window="$release_dir/native-observation"; mkdir -m 0700 "$window"; apply_start_since=@1
printf '%s\n' "$apply_origin_pin" "$release_dir" "$window_digest" "$native_claim_nonce" > "$window/pins"
for n in "${window_units[@]}"; do touch "down-$n"; rm "live-$n"; done
printf 'InvocationID=%s\n' "$gen" >"$window/$po_service.before"
native_window_boot >"$window/boot"
native_apply_start_issuer
rm "down-$unit"; printf '%032d\n' 103 >"live-$unit"
native_cutover_run collector-restart true
native_cutover_unknown 2>/dev/null
touch "$window/blocked"
rm "live-$po_service"; touch "down-$po_service" "failed-$po_service" "down-$po_socket" "failed-$po_socket"
failed="$native_claim_nonce"; native_claim_nonce=""
native_release_slot_lock
printf '%s\n' 2147483646 | tee "$native_recovery_dir/owner-pid" "$native_recovery_dir/worker-pid" >/dev/null
: > issuer.journal
po_verify_units() { [[ "$1" == "$release_dir" ]]; }
po_wait_ready() { test -f "live-$po_service"; }
native_apply_verify_collector() { [[ -f "live-$unit" && ! -f "down-$unit" ]]; }
"#;

const RECOVER_AND_ACCEPT: &str = r#"
unset -f normalize_runtime_payload_permissions native_same_window_origin native_same_window_stop native_same_window_stop_phase \
  native_same_window_recoverable native_same_window_restore_state native_same_window_restore native_same_window_issuer \
  restore_native_after_failed_cutover native_cutover_failed arm_native_cutover_restore
native_recover "$failed" 3>"$CASE/recover.out"
window_nonce="$(cat "$CASE/recover.out")"
native_apply_close_observation
native_apply_preflight new
"#;

fn recover_scenario(mutation: &str) -> String {
    [
        CUTOVER_APPLY_ORIGIN,
        RECOVER_FAILED_WINDOW_STEPS,
        mutation,
        RECOVER_AND_ACCEPT,
    ]
    .concat()
}

#[test]
fn recover_reopens_the_failed_candidate_through_acceptance() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let (dir, r) = e.window_case(&h, NORMAL_MODE, &recover_scenario(""));
    assert_eq!(r.exit_code, 0, "recovery must reach acceptance: {r}");
    assert!(
        exists(dir.join("current/accepted-window")) && !exists(dir.join("recovery")),
        "an accepted recovery carries the marker and releases its own guard"
    );

    let evidence = list_dir(&dir.join("releases/new"));
    let kept = evidence
        .iter()
        .rev()
        .find(|name| name.starts_with("native-observation-failed-"))
        .map(|name| dir.join("releases/new").join(name));
    assert!(
        kept.as_ref().is_some_and(|kept| {
            read(kept.join("guard/outcome")) == "outcome_unknown\n" && exists(kept.join("blocked"))
        }),
        "the failed window and its outcome must be kept as evidence: {evidence:?}"
    );
    require_permanent_drop_ins("recover", &dir);
    require_serving_issuer("recover", &dir);
}

const REFUSED_RECOVERIES: [(&str, &str); 12] = [
    ("no-outcome", r#"rm "$native_recovery_dir/outcome""#),
    (
        "owner-alive",
        r#"printf '%s\n' "$BASHPID" > "$native_recovery_dir/owner-pid""#,
    ),
    (
        "earlier-step",
        r#"printf 'issuer\n' > "$native_recovery_dir/step""#,
    ),
    ("other-claim", r#"failed=$(printf "%036d" 7)"#),
    ("observed", r#"touch "$window/await-observation""#),
    ("collector-down", r#"touch "down-$unit""#),
    (
        "issuer-running",
        r#"rm "down-$po_service" "failed-$po_service"; printf '%032d\n' 102 > "live-$po_service""#,
    ),
    ("unaccepted-origin", r#"rm "$old_target/accepted-window""#),
    (
        "other-previous",
        r#"ln -sfn "$release_dir" "$previous_link""#,
    ),
    ("unit-drift", r#"echo drift >> "$unit_file""#),
    (
        "foreign-dropin",
        r#"ln -s /elsewhere "$PWD/system/$po_service.d/90-native-window-$(printf "%036d" 8).conf"; systemctl daemon-reload"#,
    ),
    (
        "old-revision",
        r#"printf '%040d\n' 1 > "$release_dir/po-sandbox/revision""#,
    ),
];

#[test]
fn recover_refuses_any_other_state() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    in_parallel(&REFUSED_RECOVERIES, |&(name, mutation)| {
        let (dir, r) = e.window_case(&h, NORMAL_MODE, &recover_scenario(&format!("{mutation}\n")));
        assert_ne!(r.exit_code, 0, "{name}: recovery must refuse: {r}");
        assert!(
            exists(dir.join("recovery/claim"))
                && exists(dir.join("releases/new/native-observation/pins")),
            "{name}: a refused recovery must leave the failed guard and window in place"
        );
        assert!(
            !exists(dir.join("current/accepted-window")),
            "{name}: a refused recovery must not accept the candidate"
        );
    });
}

#[test]
fn recover_stops_with_an_unknown_outcome_when_the_issuer_stays_down() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let (dir, r) = e.window_case(
        &h,
        NORMAL_MODE,
        &recover_scenario("po_wait_ready() { false; }\n"),
    );
    assert!(
        r.exit_code != 0 && !exists(dir.join("current/accepted-window")),
        "an issuer that never becomes ready must not be accepted: {r}"
    );
    assert!(
        read(dir.join("recovery/outcome")) == "outcome_unknown\n"
            && read(dir.join("recovery/step")) == "issuer\n",
        "the new attempt must keep its guard with an unknown outcome"
    );
    assert!(
        exists(dir.join("releases/new/native-observation/blocked")),
        "the new window must be blocked"
    );
}

#[test]
fn recover_dispatch_leaves_the_earlier_staging_alone() {
    let h = Harness::new();
    let e = CutoverEnv::new(&h);
    let dispatch = [
        "window_action=recover\nset -- p r s 1 t 2 3 v recover cbf41431-6942-4bc8-8f08-3329284d31ac\n",
        "native_recover() { [[ \"$1\" == cbf41431-6942-4bc8-8f08-3329284d31ac ]]; touch \"$CASE/recovered\"; }\n",
        &e.origin_dispatch,
    ]
    .concat();
    let (dir, r) = e.window_case(&h, NORMAL_MODE, &dispatch);
    assert!(
        r.exit_code == 0 && exists(dir.join("recovered")),
        "recovery does not read the staging left by the failed apply and must not refuse it: {r}"
    );
    assert!(
        exists(dir.join("payload")),
        "recovery must leave the earlier staging in place"
    );
}
