use std::path::Path;

use hololive_shared::migration::load_dir;

use super::{EMBEDDED, embedded};

#[test]
fn the_binary_embeds_exactly_the_repository_migrations() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/migrations");
    let on_disk = load_dir(&dir).expect("repository migrations");
    let compiled = embedded().expect("embedded migrations");
    assert_eq!(compiled, on_disk);
    for (name, bytes) in EMBEDDED {
        assert_eq!(
            std::fs::read(dir.join(name)).expect("embedded file exists on disk"),
            *bytes,
            "{name}"
        );
    }
    assert!(EMBEDDED.iter().any(|(name, _)| *name == "manifest.txt"));
}
