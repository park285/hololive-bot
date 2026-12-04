package collectorartifact

import (
	"path/filepath"
	"strings"
	"testing"

	"github.com/kapu/hololive-scripttest/internal/harness"
)

const (
	target        = `--target x86_64-unknown-linux-gnu --target-cpu x86-64`
	buildArtifact = `exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" ` + target
	checkArtifact = `exec sh "$SCRIPTTEST_ROOT/scripts/build/check-hololive-collector-artifact.sh" "$1" --version "$2" --revision "$3" ` + target
)

func gitHead(t *testing.T, args ...string) string {
	t.Helper()

	r := harness.Bash(t, harness.Cmd{Script: `git -C "$SCRIPTTEST_ROOT" rev-parse "$@"`, Args: args})
	harness.Succeeds(t, "git rev-parse", r)

	return strings.TrimSpace(r.Stdout)
}

func TestCollectorBuildRejectsUnsafeInputs(t *testing.T) {
	t.Parallel()

	revision := gitHead(t, "--verify", "HEAD^{commit}")
	cases := map[string]struct{ script, version, revision string }{
		"invalid revision":                {buildArtifact, "test", "not-a-revision"},
		"unknown revision without opt-in": {buildArtifact, "test", "unknown"},
		"unsafe version":                  {buildArtifact, "bad version", revision},
		"unsupported target": {
			`exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-musl --target-cpu x86-64`,
			"test", revision,
		},
		"invalid target cpu": {
			`exec sh "$SCRIPTTEST_ROOT/scripts/build/build-hololive-collector.sh" --output-dir "$1" --version "$2" --revision "$3" --target x86_64-unknown-linux-gnu --target-cpu 'native;'`,
			"test", revision,
		},
	}

	for name, input := range cases {
		t.Run(name, func(t *testing.T) {
			t.Parallel()

			r := harness.Bash(t, harness.Cmd{
				Script: input.script,
				Args:   []string{filepath.Join(t.TempDir(), "candidate"), input.version, input.revision},
			})
			if r.ExitCode != 2 {
				t.Errorf("%s: exit = %d, want 2: %s", name, r.ExitCode, r)
			}
		})
	}
}

func TestCollectorArtifactCheckRejectsAlteredArtifacts(t *testing.T) {
	t.Parallel()

	revision := gitHead(t, "--verify", "HEAD^{commit}")
	version := gitHead(t, "--short=12", "HEAD")
	built := t.TempDir()
	harness.Succeeds(t, "collector build", harness.Bash(t, harness.Cmd{Script: buildArtifact, Args: []string{built, version, revision}}))
	harness.Succeeds(t, "collector check", harness.Bash(t, harness.Cmd{Script: checkArtifact, Args: []string{built, version, revision}}))

	t.Run("artifact from a different release", func(t *testing.T) {
		t.Parallel()

		r := harness.Bash(t, harness.Cmd{Script: checkArtifact, Args: []string{built, version + "-mismatch", revision}})
		if r.ExitCode != 1 {
			t.Errorf("exit = %d, want 1: %s", r.ExitCode, r)
		}
	})

	t.Run("host glibc older than the binary needs", func(t *testing.T) {
		t.Parallel()

		r := harness.Bash(t, harness.Cmd{Script: checkArtifact + ` --glibc-max 2.17`, Args: []string{built, version, revision}})
		if r.ExitCode != 1 {
			t.Errorf("exit = %d, want 1: %s", r.ExitCode, r)
		}
	})

	cases := map[string]string{
		"manifest identity mismatch":        `jq '.source_revision = ("0" * 40)' "$1/manifest.json" >"$2/manifest.json"`,
		"incorrect manifest version":        `jq --arg wrong "$3-mismatch" '.version = $wrong' "$1/manifest.json" >"$2/manifest.json"`,
		"incorrect manifest target cpu":     `jq '.rust.target_cpu = "x86-64-v4"' "$1/manifest.json" >"$2/manifest.json"`,
		"incorrect binary hash in manifest": `jq '.files["bin/hololive-collector"] = ("0" * 64)' "$1/manifest.json" >"$2/manifest.json"`,
		"incorrect checksum file":           `printf '%064d  %s\n' 0 bin/hololive-collector >"$2/sha256sums.txt"`,
		"collector substituted for healthcheck with matching checksums": `cp "$2/bin/hololive-collector" "$2/bin/healthcheck"
jq '.files["bin/healthcheck"] = .files["bin/hololive-collector"]' "$1/manifest.json" >"$2/manifest.json"
(cd "$2" && sha256sum bin/hololive-collector bin/healthcheck >sha256sums.txt)`,
	}
	for name, alter := range cases {
		t.Run(name, func(t *testing.T) {
			t.Parallel()

			fixture := t.TempDir()
			harness.Succeeds(t, "prepare "+name, harness.Bash(t, harness.Cmd{
				Script: `set -euo pipefail
mkdir -p "$2/bin"
cp -L "$1/bin/hololive-collector" "$1/bin/healthcheck" "$2/bin/"
cp -L "$1/sha256sums.txt" "$1/manifest.json" "$2/"
` + alter,
				Args: []string{built, fixture, version},
			}))

			r := harness.Bash(t, harness.Cmd{Script: checkArtifact, Args: []string{fixture, version, revision}})
			if r.ExitCode != 1 {
				t.Errorf("exit = %d, want 1: %s", r.ExitCode, r)
			}

			if strings.Contains(name, "healthcheck") && !strings.Contains(r.Stdout+r.Stderr, "bin/healthcheck package identity") {
				t.Errorf("substituted healthcheck was not identified: %s", r)
			}
		})
	}
}
