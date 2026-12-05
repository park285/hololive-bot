package apnative

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/kapu/hololive-scripttest/internal/harness"
)

func TestNativeJournalReadsOnlyFilesThatCanHoldTheWindow(t *testing.T) {
	t.Parallel()

	since := time.Date(2026, time.December, 4, 18, 30, 0, 0, time.UTC)
	dir := t.TempDir()

	for name, modified := range map[string]time.Time{
		"system.journal":    since.Add(-24 * time.Hour),
		"user-1001.journal": since.Add(-24 * time.Hour),
		"system@a-0000000000000001-0000000000000001.journal":    since.Add(-6 * time.Minute),
		"system@b-0000000000000002-0000000000000002.journal":    since.Add(-4 * time.Minute),
		"system@c-0000000000000003-0000000000000003.journal~":   since.Add(time.Minute),
		"user-1001@d-0000000000000004-0000000000000004.journal": since.Add(-time.Hour),
		"notes.txt": since.Add(time.Minute),
	} {
		path := filepath.Join(dir, name)
		harness.Write(t, path, "")

		if err := os.Chtimes(path, modified, modified); err != nil {
			t.Fatalf("set mtime of %s: %v", name, err)
		}
	}

	r := harness.Bash(t, harness.Cmd{Script: `slot_issuer_unit=hololive-youtube-po.service
. "$SCRIPTTEST_ROOT/scripts/deploy/lib/ap-host-native-po.sh"
native_journal_files "$1" "$2"
`, Args: []string{"2026-12-04 18:30:00 UTC", dir}})
	if r.ExitCode != 0 {
		t.Fatalf("%s", r)
	}

	got := strings.Fields(r.Stdout)

	slices.Sort(got)

	want := []string{
		"--file=" + filepath.Join(dir, "system.journal"),
		"--file=" + filepath.Join(dir, "system@b-0000000000000002-0000000000000002.journal"),
		"--file=" + filepath.Join(dir, "system@c-0000000000000003-0000000000000003.journal~"),
		"--file=" + filepath.Join(dir, "user-1001.journal"),
	}
	if !slices.Equal(got, want) {
		t.Fatalf("selected journal files:\n got %v\nwant %v", got, want)
	}
}
