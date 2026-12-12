use hololive_scripttest::{Cmd, Harness, Output, executable, fails, path, read, succeeds, write};

const GH: &str = r#"set -euo pipefail
printf '%s\n' "$*" >> "$GH_CALLS"
base=1111111111111111111111111111111111111111
match=2222222222222222222222222222222222222222
head=3333333333333333333333333333333333333333
case "$*" in
  "api repos/park285/hololive-bot/git/ref/tags/"*) echo '{"object":{"type":"tag"}}' ;;
  "api --paginate --slurp repos/park285/hololive-bot/releases?per_page=100")
    echo '[[{"tag_name":"r1.0.1","draft":false,"published_at":"2026-01-01"}]]' ;;
  "api repos/park285/hololive-bot/compare/r1.0.1...r1.0.2")
    jq -nc --arg tree "$base" --arg match "$match" --arg head "$head" --arg scenario "$SCENARIO" '
      {status:"diverged",ahead_by:2,behind_by:1,total_commits:2,base_commit:{commit:{tree:{sha:$tree}}},
       commits:[{sha:$match,commit:{tree:{sha:$tree}}},{sha:$head,commit:{tree:{sha:$head}}}]}
      | if $scenario=="direct" then .status="ahead"
        elif $scenario=="missing" then .commits[0].commit.tree.sha=$head
        elif $scenario=="duplicate" then .commits[1].commit.tree.sha=$tree
        elif $scenario=="truncated" then .total_commits=3 | .ahead_by=3
        elif $scenario=="behind" then .status="behind"
        else . end' ;;
  "api repos/park285/hololive-bot/compare/$match...r1.0.2")
    jq -nc --arg tree "$base" --arg match "$match" --arg head "$head" --arg scenario "$SCENARIO" '
      {status:"ahead",ahead_by:1,behind_by:0,base_commit:{sha:$match,commit:{tree:{sha:$tree}}},
       merge_base_commit:{sha:$match},commits:[{sha:$head}]}
      | if $scenario=="unrelated" then .status="diverged"
        elif $scenario=="moved" then .commits[0].sha=$match
        elif $scenario=="changed" then .base_commit.commit.tree.sha=$head
        else . end' ;;
  "api repos/park285/hololive-bot/releases/generate-notes -f tag_name=r1.0.2 -f previous_tag_name=r1.0.1")
    echo '{"body":"release notes"}' ;;
  *) exit 22 ;;
esac
"#;

fn preview(scenario: &str) -> (Output, String) {
    let h = Harness::new();
    let tmp = h.temp_dir();
    let log = tmp.join("calls");
    let bin = tmp.join("bin");
    executable(bin.join("gh"), GH);
    write(&log, "");
    let cmd = Cmd::new(r#"exec bash "$1" r1.0.2 r1.0.1 preview"#)
        .arg(path("scripts/publish-release.sh"))
        .env("GH_CALLS", &log)
        .env("TMPDIR", &tmp)
        .env("SCENARIO", scenario)
        .bin(bin);
    (h.bash(&cmd), read(log))
}

#[test]
fn notes_keep_the_previous_published_tag_for_direct_and_squash_merges() {
    for scenario in ["direct", "squashed"] {
        let (output, calls) = preview(scenario);
        succeeds(scenario, &output);
        assert_eq!(output.stdout.trim(), "release notes");
        assert_eq!(
            calls.matches("/compare/").count(),
            if scenario == "direct" { 1 } else { 2 }
        );
        assert_eq!(calls.matches("generate-notes").count(), 1);
        assert!(!calls.contains("release create"));
    }
}

#[test]
fn ambiguous_history_or_changed_comparison_stops_before_notes() {
    for scenario in [
        "behind",
        "missing",
        "duplicate",
        "truncated",
        "unrelated",
        "moved",
        "changed",
    ] {
        let (output, calls) = preview(scenario);
        fails(scenario, &output);
        assert!(!calls.contains("generate-notes"), "{scenario}");
        assert!(!calls.contains("release create"));
    }
}
