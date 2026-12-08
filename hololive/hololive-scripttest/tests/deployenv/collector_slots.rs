use hololive_scripttest::{Cmd, Harness, fails, path, root, succeeds, write};

const COLLECTOR_SLOT_CALLER: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.sh"
eval "$(collector_slot_preamble a "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.tsv")"
"#;

#[test]
fn slot_matches_caller_values() {
    let h = Harness::new();
    let table = path("scripts/deploy/lib/collector-slots.tsv");
    let empty = h.temp_dir().join("collector-slots.tsv");
    write(&empty, "");
    let missing = empty.with_extension("tsv.missing");
    let cases = [
        (
            "same table",
            r#"collector_slot_matches a "$1""#,
            &table,
            true,
        ),
        (
            "different value",
            r#"slot_port=1; collector_slot_matches a "$1""#,
            &table,
            false,
        ),
        (
            "other slot",
            r#"collector_slot_matches b "$1""#,
            &table,
            false,
        ),
        (
            "empty table",
            r#"collector_slot_matches a "$1""#,
            &empty,
            false,
        ),
        (
            "missing table",
            r#"collector_slot_matches a "$1""#,
            &missing,
            false,
        ),
    ];
    for (name, body, table, matches) in cases {
        let out = h.bash(&Cmd::new(format!("{COLLECTOR_SLOT_CALLER}{body}")).arg(table));
        if matches {
            succeeds(name, &out);
        } else {
            fails(name, &out);
        }
    }
}

#[test]
fn slots_file_follows_the_sourced_library() {
    let h = Harness::new();
    let lib = path("scripts/deploy/lib");
    let want = lib
        .join("collector-slots.tsv")
        .canonicalize()
        .expect("resolve collector-slots.tsv");
    let cases = [
        (
            "absolute",
            Cmd::new(
                r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.sh"; collector_slots_file"#,
            ),
        ),
        (
            "relative",
            Cmd::new(". scripts/deploy/lib/collector-slots.sh; collector_slots_file").dir(root()),
        ),
        (
            "bare name",
            Cmd::new(". collector-slots.sh; collector_slots_file").dir(&lib),
        ),
    ];
    for (name, cmd) in cases {
        let out = h.bash(&cmd);
        succeeds(name, &out);
        assert_eq!(
            out.stdout.trim_end_matches('\n'),
            want.to_string_lossy(),
            "{name}"
        );
    }
}
