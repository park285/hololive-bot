use std::assert_matches;
use std::collections::HashMap;
use std::io;
use std::time::Duration;

use super::session::milliseconds;
use super::{
    BASELINE, LedgerTable, LedgerTableError, LoadError, ManifestError, load, parse_manifest,
    receipts, sha256_hex,
};

#[test]
fn manifest_lists_names_in_order_and_skips_comments() {
    let text = "# epoch 5\r\n\n001 001_a.sql\r\n  9   009_b.sql  \n010 010_c.sql\n";
    assert_eq!(
        parse_manifest(text),
        Ok(vec![
            "001_a.sql".to_owned(),
            "009_b.sql".to_owned(),
            "010_c.sql".to_owned()
        ])
    );
}

#[test]
fn manifest_rejects_malformed_entries() {
    let cases = [
        (
            "001",
            ManifestError::Malformed {
                line: 1,
                text: "001".to_owned(),
            },
        ),
        (
            "001 a.sql extra",
            ManifestError::Malformed {
                line: 1,
                text: "001 a.sql extra".to_owned(),
            },
        ),
        (
            "01a a.sql",
            ManifestError::OrderNotDecimal {
                line: 1,
                order: "01a".to_owned(),
            },
        ),
        (
            "001 dir/a.sql",
            ManifestError::InvalidName {
                line: 1,
                name: "dir/a.sql".to_owned(),
            },
        ),
        (
            "001 a.SQL",
            ManifestError::InvalidName {
                line: 1,
                name: "a.SQL".to_owned(),
            },
        ),
        ("# only comments\n", ManifestError::Empty),
    ];
    for (text, expected) in cases {
        assert_eq!(parse_manifest(text), Err(expected), "{text:?}");
    }
}

#[test]
fn manifest_rejects_duplicates_and_unordered_entries() {
    let cases = [
        (
            "001 a.sql\n001 b.sql",
            ManifestError::DuplicateOrder {
                line: 2,
                order: "001".to_owned(),
                first: 1,
            },
        ),
        (
            "001 a.sql\n002 a.sql",
            ManifestError::DuplicateName {
                line: 2,
                name: "a.sql".to_owned(),
                first: 1,
            },
        ),
        (
            "010 a.sql\n9 b.sql",
            ManifestError::NotAscending {
                line: 2,
                order: "9".to_owned(),
                previous: "010".to_owned(),
            },
        ),
        (
            "002 a.sql\n0002 b.sql",
            ManifestError::NotAscending {
                line: 2,
                order: "0002".to_owned(),
                previous: "002".to_owned(),
            },
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(parse_manifest(text), Err(expected), "{text:?}");
    }
}

type Entry<'a> = (&'a str, &'a [u8]);

fn tree(files: &[Entry<'_>]) -> HashMap<String, Vec<u8>> {
    files
        .iter()
        .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
        .collect()
}

fn load_tree(files: &HashMap<String, Vec<u8>>) -> Result<Vec<super::File>, LoadError> {
    load(|name| {
        files
            .get(name)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    })
}

fn baseline_tree(manifest: &str, extra: &[Entry<'_>]) -> HashMap<String, Vec<u8>> {
    let contract = format!("contracts/{BASELINE}");
    let mut files = tree(&[
        ("manifest.txt", manifest.as_bytes()),
        (BASELINE, b"abc"),
        (contract.as_str(), b"SELECT 'fixture', true;\n"),
    ]);
    files.extend(tree(extra));
    files
}

#[test]
fn load_checksums_raw_bytes_and_keeps_contracts() {
    let files = load_tree(&baseline_tree(&format!("001 {BASELINE}\n"), &[])).expect("load");
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].checksum,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(files[0].sql, "abc");
    assert_eq!(files[0].contract, "SELECT 'fixture', true;\n");
    assert_eq!(
        receipts(&files),
        format!("{}  {BASELINE}", files[0].checksum)
    );
}

#[test]
fn load_enforces_baseline_and_epoch5_names() {
    let wrong_first = load_tree(&baseline_tree("001 002_epoch5_a.sql\n", &[]));
    assert_matches!(wrong_first, Err(LoadError::BaselineFirst));
    for name in [
        "003_epoch5_a.sql",
        "002_epoch5_.sql",
        "002_epoch5_A.sql",
        "002_epoch3_a.sql",
        "002_epoch4_a.sql",
        "02_epoch5_a.sql",
    ] {
        let manifest = format!("001 {BASELINE}\n002 {name}\n");
        let result = load_tree(&baseline_tree(&manifest, &[(name, b"x")]));
        assert_matches!(
            &result,
            Err(LoadError::InvalidName { position: 2, name: found }) if found == name,
            "{name}: {result:?}",
        );
    }
}

#[test]
fn load_reports_missing_contracts_and_non_utf8_sql() {
    let manifest = format!("001 {BASELINE}\n002 002_epoch5_a.sql\n");
    let missing = load_tree(&baseline_tree(&manifest, &[("002_epoch5_a.sql", b"x")]));
    assert_matches!(
        missing,
        Err(LoadError::ReadContract { ref name, .. }) if name == "002_epoch5_a.sql",
    );
    let invalid = load_tree(&baseline_tree(
        &manifest,
        &[
            ("002_epoch5_a.sql", b"\xff"),
            ("contracts/002_epoch5_a.sql", b"SELECT 'fixture', true"),
        ],
    ));
    assert_matches!(invalid, Err(LoadError::NotUtf8 { ref name }) if name == "002_epoch5_a.sql");
}

#[test]
fn receipts_join_lines_without_a_trailing_newline() {
    let manifest = format!("001 {BASELINE}\n002 002_epoch5_a.sql\n");
    let files = load_tree(&baseline_tree(
        &manifest,
        &[
            ("002_epoch5_a.sql", b""),
            ("contracts/002_epoch5_a.sql", b"SELECT 'fixture', true"),
        ],
    ))
    .expect("load");
    assert_eq!(
        receipts(&files),
        format!(
            "{}  {BASELINE}\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  002_epoch5_a.sql",
            files[0].checksum
        )
    );
    assert_eq!(sha256_hex([b"a".as_slice(), b"bc"]), files[0].checksum);
}

#[test]
fn ledger_tables_are_validated_and_quoted() {
    let table: LedgerTable = " public . schema_migrations ".parse().expect("valid");
    assert_eq!(
        crate::postgres::Fragment::text(&table),
        "\"public\".\"schema_migrations\""
    );
    assert!("ledger_2".parse::<LedgerTable>().is_ok());
    assert_eq!("  ".parse::<LedgerTable>(), Err(LedgerTableError::Empty));
    let long = "l".repeat(64);
    for bad in ["public.", "2ledger", "a\"b", "a b", "a-b", long.as_str()] {
        assert_matches!(
            bad.parse::<LedgerTable>(),
            Err(LedgerTableError::InvalidPart { .. }),
            "{bad}",
        );
    }
}

#[test]
fn ledger_tables_name_at_most_three_parts() {
    assert!(
        "hololive.public.schema_migrations"
            .parse::<LedgerTable>()
            .is_ok()
    );
    assert_eq!(
        "a.b.c.d".parse::<LedgerTable>(),
        Err(LedgerTableError::TooManyParts("a.b.c.d".to_owned()))
    );
}

#[test]
fn session_timeouts_round_up_to_milliseconds() {
    assert_eq!(milliseconds(Duration::from_nanos(1)), "1ms");
    assert_eq!(milliseconds(Duration::from_millis(1)), "1ms");
    assert_eq!(milliseconds(Duration::from_micros(1500)), "2ms");
    assert_eq!(milliseconds(Duration::from_secs(10)), "10000ms");
}
