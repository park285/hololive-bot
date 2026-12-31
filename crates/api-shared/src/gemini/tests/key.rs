use std::assert_matches;
use std::path::Path;

use crate::gemini::{ApiKey, KeyError, load_api_key};

const KEY: &str = "AIzaSyTestKey_0123456789abcdef";

fn load(contents: &[u8]) -> Result<ApiKey, KeyError> {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("key");
    std::fs::write(&path, contents).expect("write");
    load_api_key(&path)
}

#[test]
fn api_key_files_hold_only_a_trimmed_key() {
    assert_eq!(
        load(format!(" {KEY}\n").as_bytes()).expect("key"),
        KEY.parse::<ApiKey>().expect("key")
    );
    for contents in [
        b"short".to_vec(),
        format!("{KEY} {KEY}").into_bytes(),
        vec![b'a'; 257],
        vec![b'a'; 300],
        format!("{KEY}\n{}", " ".repeat(300)).into_bytes(),
        format!("{KEY}\u{e9}").into_bytes(),
    ] {
        let error = load(&contents).expect_err("invalid key file");
        assert_matches!(error, KeyError::Format, "{error:?}");
        assert_eq!(
            error.to_string(),
            "gemini api key file must hold only the key"
        );
    }
    assert!(load(&[b'a'; 256]).is_ok());
}

#[test]
fn api_key_paths_must_be_absolute_and_stay_in_their_directory() {
    let relative = load_api_key(Path::new("key")).expect_err("relative");
    assert_eq!(relative.to_string(), "gemini api key path must be absolute");
    let dir = tempfile::tempdir().expect("dir");
    let missing = load_api_key(&dir.path().join("missing")).expect_err("missing");
    assert_matches!(missing, KeyError::Open(_));
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("key");
    std::fs::write(&target, KEY).expect("write");
    let link = dir.path().join("key");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    assert_matches!(load_api_key(&link), Err(KeyError::Escapes));
    let inside = dir.path().join("real");
    std::fs::write(&inside, KEY).expect("write");
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&inside, &alias).expect("symlink");
    assert!(load_api_key(&alias).is_ok());
}

#[test]
fn non_regular_api_key_paths_are_rejected() {
    let dir = tempfile::tempdir().expect("dir");
    assert_matches!(load_api_key(dir.path()), Err(KeyError::Read));
}

#[test]
fn settings_keep_the_go_env_names_and_treat_empty_as_disabled() {
    use crate::gemini::Settings;
    let env = envutil::Env::from_pairs([
        ("SCHEDULE_POSTER_GEMINI_API_KEY_FILE", "/run/keys/poster"),
        ("BROADCAST_TYPE_GEMINI_API_KEY_FILE", ""),
    ]);
    let settings = Settings::from_env(&env).expect("settings");
    assert_eq!(
        settings.schedule_poster_key_file.as_deref(),
        Some(Path::new("/run/keys/poster"))
    );
    assert_eq!(settings.broadcast_type_key_file, None);
    let raw = Settings::from_env(&envutil::Env::from_pairs([(
        "BROADCAST_TYPE_GEMINI_API_KEY_FILE",
        " /k ",
    )]))
    .expect("raw");
    assert_eq!(
        raw.broadcast_type_key_file.as_deref(),
        Some(Path::new(" /k "))
    );
    assert_eq!(
        Settings::from_env(&envutil::Env::from_pairs(Vec::<(&str, &str)>::new())).expect("unset"),
        Settings::default()
    );
}
