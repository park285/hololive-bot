package apnative

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/kapu/hololive-scripttest/internal/harness"
)

const disarmFixture = `
set -euo pipefail
slot_root="$CASE/slot"
sudo() { [[ "$1" != -n ]] || shift; "$@"; }
. "$CUTOVER_LIB"
mkdir -p "$CASE/system/issuer.service.d" "$CASE/system/collector.service.d" "$slot_root/releases/failed/native-observation/policy"
printf '[Unit]\n' > "$CASE/system/issuer.service.d/90-native-window-permanent.conf"
ln -sT "$slot_root/releases/failed/native-observation/policy/issuer.service.conf" \
  "$CASE/system/issuer.service.d/90-native-window-34ccfaf0-6412-43ea-9727-45acfcc0c9d7.conf"
`

func disarm(t *testing.T, extra string) (string, harness.Result) {
	t.Helper()

	dir := filepath.Join(t.TempDir(), "case")
	if err := os.Mkdir(dir, 0o700); err != nil {
		t.Fatalf("create case: %v", err)
	}

	script := disarmFixture + extra +
		"native_disarm_failed_window \"$CASE/system\" \"$slot_root/releases\" issuer.socket issuer.service collector.service\n"

	return dir, harness.Bash(t, harness.Cmd{Script: script, Env: []string{
		"CASE=" + dir,
		"CUTOVER_LIB=" + harness.Path(t, "scripts/deploy/lib/ap-host-native-cutover.sh"),
	}})
}

func TestRollbackDisarmsTheWindowOfAFailedApply(t *testing.T) {
	t.Parallel()

	dir, r := disarm(t, "")
	if r.ExitCode != 0 {
		t.Fatalf("%s", r)
	}

	entries := listDir(t, filepath.Join(dir, "system", "issuer.service.d"))
	if len(entries) != 1 || entries[0].Name() != "90-native-window-permanent.conf" {
		t.Fatalf("issuer drop-ins after disarm: %v", entries)
	}

	if !strings.Contains(r.Stdout, "disarmed failed window drop-in") {
		t.Fatalf("disarm must report what it removed: %s", r)
	}
}

func TestRollbackRefusesAWindowLinkOutsideAReleasePolicy(t *testing.T) {
	t.Parallel()

	for name, extra := range map[string]string{
		"foreign-target": `ln -sT /etc/passwd "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
`,
		"other-unit-policy": `ln -sT "$slot_root/releases/failed/native-observation/policy/issuer.service.conf" "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
`,
		"regular-file": `printf '[Unit]\n' > "$CASE/system/collector.service.d/90-native-window-11111111-1111-1111-1111-111111111111.conf"
`,
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()

			dir, r := disarm(t, extra)
			if r.ExitCode == 0 {
				t.Fatalf("an unexpected window drop-in must stop the rollback: %s", r)
			}

			if !exists(filepath.Join(dir, "system", "collector.service.d", "90-native-window-11111111-1111-1111-1111-111111111111.conf")) {
				t.Fatal("a refused drop-in must be kept as evidence")
			}
		})
	}
}
