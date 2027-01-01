use std::assert_matches;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use tempfile::TempDir;

use super::{SecretError, read};

const AUTH_TOKEN: &str = "0123456789abcdef0123456789abcdef01234567";
const CT0: &str = "fedcba9876543210fedcba9876543210";

fn stored(directory: &TempDir, document: &str, mode: u32) -> PathBuf {
    let path = directory.path().join("cookies.json");
    fs::write(&path, document).expect("write secret");
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod secret");
    path
}

fn document(auth_token: &str, ct0: &str) -> String {
    format!(r#"{{"auth_token":"{auth_token}","ct0":"{ct0}"}}"#)
}

#[test]
fn a_private_cookie_document_becomes_sensitive_headers() {
    let directory = TempDir::new().expect("tempdir");
    for mode in [0o400, 0o440] {
        let cookies = read(&stored(&directory, &document(AUTH_TOKEN, CT0), mode)).expect("cookies");
        assert_eq!(
            cookies.cookie.to_str().expect("cookie"),
            format!("auth_token={AUTH_TOKEN}; ct0={CT0}")
        );
        assert_eq!(cookies.csrf.to_str().expect("csrf"), CT0);
        assert!(cookies.cookie.is_sensitive() && cookies.csrf.is_sensitive());
        assert!(!format!("{:?} {:?}", cookies.cookie, cookies.csrf).contains(CT0));
        fs::remove_file(directory.path().join("cookies.json")).expect("remove secret");
    }
}

#[test]
fn a_secret_other_logins_can_read_or_write_is_refused() {
    let directory = TempDir::new().expect("tempdir");
    for mode in [0o600, 0o444, 0o640] {
        let path = stored(&directory, &document(AUTH_TOKEN, CT0), mode);
        assert_matches!(read(&path), Err(SecretError::NotPrivate), "{mode:o}");
        fs::remove_file(path).expect("remove secret");
    }
}

#[test]
fn a_missing_or_linked_secret_is_unavailable() {
    let directory = TempDir::new().expect("tempdir");
    let missing = directory.path().join("absent.json");
    assert_matches!(read(&missing), Err(SecretError::Unavailable(_)));
    let target = stored(&directory, &document(AUTH_TOKEN, CT0), 0o400);
    let linked = directory.path().join("linked.json");
    symlink(&target, &linked).expect("symlink");
    assert_matches!(read(&linked), Err(SecretError::Unavailable(_)));
}

#[test]
fn a_document_outside_the_contract_is_refused() {
    let directory = TempDir::new().expect("tempdir");
    let one = document(AUTH_TOKEN, CT0);
    let noted = one.replacen('{', r#"{"note":"","#, 1);
    let listed = format!(r#"{{"accounts":[{one}]}}"#);
    for invalid in [
        noted.as_str(),
        listed.as_str(),
        r#"{"auth_token":"0123456789abcdef"}"#,
        "auth=1",
        "",
    ] {
        let path = stored(&directory, invalid, 0o400);
        assert_matches!(read(&path), Err(SecretError::Document), "{invalid}");
        fs::remove_file(path).expect("remove secret");
    }
}

#[test]
fn cookies_outside_the_token_alphabet_are_refused() {
    let directory = TempDir::new().expect("tempdir");
    let long = "a".repeat(513);
    for (auth_token, ct0) in [
        ("short", CT0),
        (AUTH_TOKEN, "fedcba9876543210; x=1"),
        (AUTH_TOKEN, "fedcba9876543210\\r\\nx"),
        (long.as_str(), CT0),
    ] {
        let path = stored(&directory, &document(auth_token, ct0), 0o400);
        assert_matches!(read(&path), Err(SecretError::Cookies), "{ct0}");
        fs::remove_file(path).expect("remove secret");
    }
}
