package apnative

import (
	"path/filepath"
	"strings"
	"testing"

	"github.com/kapu/hololive-scripttest/internal/harness"
)

const recoverFailedWindow = cutoverApplyOrigin + `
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
printf '%s\n' 2147483646 | tee "$native_recovery_dir/owner-pid" "$native_recovery_dir/worker-pid" >/dev/null
: > issuer.journal
po_verify_units() { [[ "$1" == "$release_dir" ]]; }
po_wait_ready() { test -f "live-$po_service"; }
native_apply_verify_collector() { [[ -f "live-$unit" && ! -f "down-$unit" ]]; }
`

const recoverAndAccept = `
unset -f normalize_runtime_payload_permissions native_same_window_origin native_same_window_stop native_same_window_stop_phase \
  native_same_window_recoverable native_same_window_restore_state native_same_window_restore native_same_window_issuer \
  restore_native_after_failed_cutover native_cutover_failed arm_native_cutover_restore
native_recover "$failed" 3>"$CASE/recover.out"
window_nonce="$(cat "$CASE/recover.out")"
native_apply_close_observation
native_apply_preflight new
`

func TestRecoverReopensTheFailedCandidateThroughAcceptance(t *testing.T) {
	t.Parallel()

	e := newCutoverEnv(t)
	dir, r := e.windowCase(t, normalMode, recoverFailedWindow+recoverAndAccept)

	if r.ExitCode != 0 {
		t.Fatalf("recovery must reach acceptance: %s", r)
	}

	if !exists(filepath.Join(dir, "current/accepted-window")) || exists(filepath.Join(dir, "recovery")) {
		t.Fatal("an accepted recovery carries the marker and releases its own guard")
	}

	evidence := listDir(t, filepath.Join(dir, "releases/new"))

	var kept string

	for _, entry := range evidence {
		if strings.HasPrefix(entry.Name(), "native-observation-failed-") {
			kept = filepath.Join(dir, "releases/new", entry.Name())
		}
	}

	if kept == "" || harness.Read(t, filepath.Join(kept, "guard/outcome")) != "outcome_unknown\n" || !exists(filepath.Join(kept, "blocked")) {
		t.Fatalf("the failed window and its outcome must be kept as evidence: %v", evidence)
	}

	requirePermanentDropIns(t, dir)
	requireServingIssuer(t, dir)
}

func TestRecoverRefusesAnyOtherState(t *testing.T) {
	t.Parallel()

	e := newCutoverEnv(t)

	for _, c := range []struct{ name, mutation string }{
		{"no-outcome", `rm "$native_recovery_dir/outcome"`},
		{"owner-alive", `printf '%s\n' "$BASHPID" > "$native_recovery_dir/owner-pid"`},
		{"earlier-step", `printf 'issuer\n' > "$native_recovery_dir/step"`},
		{"other-claim", `failed=$(printf "%036d" 7)`},
		{"observed", `touch "$window/await-observation"`},
		{"collector-down", `touch "down-$unit"`},
		{"issuer-running", `rm "down-$po_service" "failed-$po_service"; printf '%032d\n' 102 > "live-$po_service"`},
		{"unaccepted-origin", `rm "$old_target/accepted-window"`},
		{"other-previous", `ln -sfn "$release_dir" "$previous_link"`},
		{"unit-drift", `echo drift >> "$unit_file"`},
		{"foreign-dropin", `ln -s /elsewhere "$PWD/system/$po_service.d/90-native-window-$(printf "%036d" 8).conf"; systemctl daemon-reload`},
		{"old-revision", `printf '%040d\n' 1 > "$release_dir/po-sandbox/revision"`},
	} {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()

			dir, r := e.windowCase(t, normalMode, recoverFailedWindow+c.mutation+"\n"+recoverAndAccept)
			if r.ExitCode == 0 {
				t.Fatalf("recovery must refuse: %s", r)
			}

			if !exists(filepath.Join(dir, "recovery/claim")) || !exists(filepath.Join(dir, "releases/new/native-observation/pins")) {
				t.Fatal("a refused recovery must leave the failed guard and window in place")
			}

			if exists(filepath.Join(dir, "current/accepted-window")) {
				t.Fatal("a refused recovery must not accept the candidate")
			}
		})
	}
}

func TestRecoverStopsWithAnUnknownOutcomeWhenTheIssuerStaysDown(t *testing.T) {
	t.Parallel()

	e := newCutoverEnv(t)
	dir, r := e.windowCase(t, normalMode, recoverFailedWindow+"po_wait_ready() { false; }\n"+recoverAndAccept)

	if r.ExitCode == 0 || exists(filepath.Join(dir, "current/accepted-window")) {
		t.Fatalf("an issuer that never becomes ready must not be accepted: %s", r)
	}

	if harness.Read(t, filepath.Join(dir, "recovery/outcome")) != "outcome_unknown\n" || harness.Read(t, filepath.Join(dir, "recovery/step")) != "issuer\n" {
		t.Fatal("the new attempt must keep its guard with an unknown outcome")
	}

	if !exists(filepath.Join(dir, "releases/new/native-observation/blocked")) {
		t.Fatal("the new window must be blocked")
	}
}

func TestRecoverDispatchLeavesTheEarlierStagingAlone(t *testing.T) {
	t.Parallel()

	e := newCutoverEnv(t)
	dispatch := "window_action=recover\nset -- p r s 1 t 2 3 v recover cbf41431-6942-4bc8-8f08-3329284d31ac\n" +
		"native_recover() { [[ \"$1\" == cbf41431-6942-4bc8-8f08-3329284d31ac ]]; touch \"$CASE/recovered\"; }\n" + e.originDispatch
	dir, r := e.windowCase(t, normalMode, dispatch)

	if r.ExitCode != 0 || !exists(filepath.Join(dir, "recovered")) {
		t.Fatalf("recovery does not read the staging left by the failed apply and must not refuse it: %s", r)
	}

	if !exists(filepath.Join(dir, "payload")) {
		t.Fatal("recovery must leave the earlier staging in place")
	}
}
