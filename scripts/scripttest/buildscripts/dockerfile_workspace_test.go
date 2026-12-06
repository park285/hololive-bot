package buildscripts

import (
	"os"
	"strings"
	"testing"

	"github.com/kapu/hololive-scripttest/internal/harness"
)

func workspaceMembers(t *testing.T) []string {
	t.Helper()

	raw, err := os.ReadFile(harness.Path(t, "Cargo.toml"))
	if err != nil {
		t.Fatalf("read Cargo.toml: %v", err)
	}

	var members []string

	inMembers := false

	for line := range strings.SplitSeq(string(raw), "\n") {
		trimmed := strings.TrimSpace(line)

		if !inMembers {
			if trimmed == "members = [" {
				inMembers = true
			}

			continue
		}

		if trimmed == "]" {
			return members
		}

		entry := strings.Trim(strings.TrimSuffix(trimmed, ","), `"`)
		if entry != "" {
			members = append(members, entry)
		}
	}

	t.Fatal("Cargo.toml [workspace] members block did not terminate")

	return nil
}

func assertContainsLine(t *testing.T, path, want string) {
	t.Helper()

	raw, err := os.ReadFile(harness.Path(t, path))
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}

	for line := range strings.SplitSeq(string(raw), "\n") {
		if strings.TrimSpace(line) == want {
			return
		}
	}

	t.Errorf("%s is missing line %q", path, want)
}

func TestRustDockerfilesIncludeAllWorkspaceMembers(t *testing.T) {
	members := workspaceMembers(t)
	if len(members) == 0 {
		t.Fatal("expected at least one workspace member in Cargo.toml")
	}

	dockerfiles := []string{
		"hololive/hololive-collector/Dockerfile",
		"hololive/hololive-collector/Dockerfile.po-sandbox",
	}
	dockerignores := []string{
		"hololive/hololive-collector/Dockerfile.dockerignore",
		"hololive/hololive-collector/Dockerfile.po-sandbox.dockerignore",
	}

	for _, member := range members {
		copyLine := "COPY --link " + member + " ./" + member

		for _, dockerfile := range dockerfiles {
			assertContainsLine(t, dockerfile, copyLine)
		}

		ignoreLines := []string{
			"!" + member + "/",
			"!" + member + "/Cargo.toml",
			"!" + member + "/src/",
			"!" + member + "/src/**",
		}

		for _, dockerignore := range dockerignores {
			for _, want := range ignoreLines {
				assertContainsLine(t, dockerignore, want)
			}
		}
	}
}
