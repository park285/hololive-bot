use std::assert_matches;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use hololive_shared::secret::Secret;

use super::{Cipher, Cookies, ErrorCode, KeyError, SealError, key};

fn cookies(auth: char, csrf: char) -> Cookies {
    Cookies::new(
        Secret::new(auth.to_string().repeat(40)),
        Secret::new(csrf.to_string().repeat(64)),
    )
    .expect("valid cookies")
}

fn cipher(fill: u8) -> Cipher {
    Cipher::new(&[fill; 32]).expect("32-byte key")
}

#[test]
fn sealing_uses_a_fresh_nonce_and_opens_back() {
    let cipher = cipher(2);
    let first = cipher.seal(&cookies('a', 'b')).expect("seal");
    let second = cipher.seal(&cookies('a', 'b')).expect("seal");
    assert_ne!(first, second);
    assert_eq!(first.first(), Some(&1));
    assert_eq!(
        first.len(),
        1 + 12 + br#"{"auth_token":"","ct0":""}"#.len() + 40 + 64 + 16
    );
    assert_eq!(cipher.open(&first), Ok(cookies('a', 'b')));
}

#[test]
fn foreign_or_damaged_ciphertext_does_not_open() {
    let sealed = cipher(2).seal(&cookies('a', 'b')).expect("seal");
    assert_eq!(cipher(3).open(&sealed), Err(SealError::Decrypt));
    let mut damaged = sealed.clone();
    let last = damaged.last_mut().expect("non-empty");
    *last ^= 1;
    assert_eq!(cipher(2).open(&damaged), Err(SealError::Decrypt));
    let mut versioned = sealed;
    let version = versioned.first_mut().expect("non-empty");
    *version = 2;
    assert_eq!(cipher(2).open(&versioned), Err(SealError::Encoding));
    assert_eq!(cipher(2).open(&[1; 12]), Err(SealError::Encoding));
    assert_eq!(cipher(2).open(&[]), Err(SealError::Encoding));
    assert_eq!(cipher(2).open(&[1; 20]), Err(SealError::Decrypt));
}

const GO_SEALED: &str = "01f98a9cee240c826ba9f6a682ae6d887544c7991ce956f514c5d1c3a15f95352eea16a88b901201875b8b5afd353e00692f4bff9ae4803f3d77b60f27ed3bad548d02868c225421b6ad8f243c11181439d28560971212a6fe2291dcfdb840b7632d29faeac5f48a47d822de77b338f09fad5f1909e38cc465c75e7e978355190a155193a8f4e621d04a79dc67cf065444f46063baa35b0b8715ce60cce17a";

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digits = std::str::from_utf8(pair).expect("ascii hex");
            u8::from_str_radix(digits, 16).expect("hex byte")
        })
        .collect()
}

#[test]
fn a_session_sealed_by_go_opens() {
    assert_eq!(cipher(1).open(&bytes(GO_SEALED)), Ok(cookies('a', 'b')));
}

#[test]
fn cookies_keep_their_wire_shape() {
    let wire = serde_json::to_string(&cookies('a', 'b')).expect("encode");
    assert_eq!(
        wire,
        format!(
            r#"{{"auth_token":"{}","ct0":"{}"}}"#,
            "a".repeat(40),
            "b".repeat(64)
        )
    );
    assert_eq!(
        serde_json::from_str::<Cookies>(&wire).ok(),
        Some(cookies('a', 'b'))
    );
    let extra = wire.replace('}', r#","x":1}"#);
    assert!(serde_json::from_str::<Cookies>(&extra).is_err());
    assert!(!format!("{:?}", cookies('a', 'b')).contains("aaaa"));
}

#[test]
fn cookies_reject_bad_values() {
    for (auth, csrf) in [
        ("a".repeat(15), "b".repeat(16)),
        ("a".repeat(16), "b".repeat(513)),
        (format!("{}=", "a".repeat(20)), "b".repeat(16)),
    ] {
        assert!(Cookies::new(Secret::new(auth), Secret::new(csrf)).is_err());
    }
}

#[test]
fn error_codes_round_trip() {
    for code in ErrorCode::ALL {
        assert_eq!(code.into_str().parse::<ErrorCode>(), Ok(code));
    }
    assert!("auth_token=secret".parse::<ErrorCode>().is_err());
    assert!("".parse::<ErrorCode>().is_err());
}

#[test]
fn error_codes_map_to_session_states() {
    assert_eq!(ErrorCode::state(None), "connected");
    assert_eq!(
        ErrorCode::state(Some(ErrorCode::Authentication)),
        "auth_required"
    );
    assert_eq!(
        ErrorCode::state(Some(ErrorCode::RateLimited)),
        "rate_limited"
    );
    assert_eq!(
        ErrorCode::state(Some(ErrorCode::AuthenticationPending)),
        "error"
    );
}

fn key_file(dir: &Path, text: &str, mode: u32) -> std::path::PathBuf {
    let path = dir.join("key");
    fs::write(&path, text).expect("write key");
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod key");
    path
}

#[test]
fn a_private_hex_key_file_loads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = key_file(dir.path(), &format!("{}\n", "ab".repeat(32)), 0o600);
    assert_eq!(key::read(&path).map(|key| *key).ok(), Some([0xab; 32]));
}

#[test]
fn key_files_must_be_absolute_regular_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = key_file(dir.path(), &"ab".repeat(32), 0o600);
    let link = dir.path().join("link");
    symlink(&path, &link).expect("symlink");
    assert_matches!(key::read(&link), Err(KeyError::NotRegular));
    assert_matches!(
        key::read(Path::new("relative/key")),
        Err(KeyError::Relative)
    );
}

#[test]
fn key_files_must_be_private_hex() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (text, mode) in [("ab".repeat(32), 0o640), ("ab".repeat(33), 0o600)] {
        let path = key_file(dir.path(), &text, mode);
        assert_matches!(key::read(&path), Err(KeyError::NotPrivate));
    }
    for text in ["zz".repeat(32), "ab".repeat(16)] {
        let path = key_file(dir.path(), &text, 0o600);
        assert_matches!(key::read(&path), Err(KeyError::Encoding));
    }
}
