use std::path::Path;

use hololive_scripttest::{Cmd, Harness, Output, fails, succeeds, symlink, write};

const VALIDATE: &str = r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/compose-env.sh"; compose_env_validate_file_format "$1""#;

fn validate(h: &Harness, path: &Path) -> Output {
    h.bash(&Cmd::new(VALIDATE).arg(path))
}

fn env_file(h: &Harness, content: &str) -> std::path::PathBuf {
    let path = h.temp_dir().join("env");
    write(&path, content);
    path
}

#[test]
fn accepts_literal_files() {
    let h = Harness::new();
    for (name, content) in [
        (
            "valid env",
            "DB_PASSWORD=db-secret\nCACHE_PASSWORD=cache-secret\nCOLLECTOR_RUNTIME_ALLOWED=false\n",
        ),
        (
            "CRLF, empty values and quoted spaces",
            "KEY=value\r\nEMPTY=\r\nQUOTED=\"two words\"\r\n",
        ),
    ] {
        succeeds(name, &validate(&h, &env_file(&h, content)));
    }
}

#[test]
fn key_exists_matches_whole_keys() {
    let h = Harness::new();
    let path = env_file(&h, "ABC=1\r\nEMPTY=\n#COMMENTED=1\n");
    for (key, exists) in [
        ("ABC", true),
        ("EMPTY", true),
        ("AB", false),
        ("ABCD", false),
        ("A.C", false),
        ("COMMENTED", false),
    ] {
        let out = h.bash(
            &Cmd::new(r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/compose-env.sh"; compose_env_key_exists_in_file "$1" "$2""#)
                .arg(&path)
                .arg(key),
        );
        if exists {
            succeeds(key, &out);
        } else {
            fails(key, &out);
        }
    }
}

#[test]
fn rejects_unsafe_content() {
    let h = Harness::new();
    for (name, content) in [
        ("leading export", "export DB_PASSWORD=x\n"),
        ("command substitution", "DB_PASSWORD=$(cat /secret)\n"),
        ("invalid key", "DB-PASSWORD=x\n"),
        ("missing equals", "DB_PASSWORD\n"),
        ("key whitespace", " DB_PASSWORD=x\n"),
        ("control character", "DB_PASSWORD=a\tb\n"),
        ("duplicate key", "DB_PASSWORD=a\nDB_PASSWORD=b\n"),
        ("value leading whitespace", "KEY= leading\n"),
        ("value trailing whitespace", "KEY=trailing \n"),
        ("value embedded control", "KEY=embedded\x01control\n"),
        ("value backticks", "KEY=`id`\n"),
    ] {
        fails(name, &validate(&h, &env_file(&h, content)));
    }
}

#[test]
fn rejects_non_regular_files() {
    let h = Harness::new();
    let dir = h.temp_dir();
    let valid = dir.join("valid.env");
    write(&valid, "DB_PASSWORD=x\n");
    write(dir.join("empty.env"), "");
    symlink(&valid, dir.join("link.env"));
    succeeds(
        "mkfifo",
        &h.bash(&Cmd::new(r#"mkfifo -m 600 "$1""#).arg(dir.join("pipe.env"))),
    );
    for name in ["empty.env", "link.env", "pipe.env", ".", "missing.env"] {
        fails(name, &validate(&h, &dir.join(name)));
    }
}

#[test]
fn diagnostics_omit_invalid_key_input() {
    let h = Harness::new();
    for line in [
        "synthetic-sensitive-key-token=value",
        " synthetic-sensitive-key-token=value",
    ] {
        let out = validate(&h, &env_file(&h, &format!("{line}\n")));
        fails("invalid key", &out);
        assert!(
            !out.combined()
                .contains("synthetic-sensitive-key-token=value"),
            "diagnostics exposed the rejected input: {out}"
        );
    }
}
