use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = PathBuf::from(manifest_dir).join("scripts/migrations");
    println!("cargo::rerun-if-changed={}", root.display());
    println!(
        "cargo::rerun-if-changed={}",
        root.join("contracts").display()
    );
    let mut names = embedded_names(&root, "", |name| name == "manifest.txt" || is_sql(name));
    names.extend(embedded_names(
        &root.join("contracts"),
        "contracts/",
        is_sql,
    ));
    names.sort();
    let mut generated = String::from("static EMBEDDED: &[Embedded] = &[\n");
    for name in &names {
        let path = root.join(name);
        let path = path.to_str().expect("migration paths are UTF-8");
        writeln!(generated, "    ({name:?}, include_bytes!({path:?})),")
            .expect("writing to a String cannot fail");
    }
    generated.push_str("];\n");
    let out_dir = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(PathBuf::from(out_dir).join("migrations.rs"), generated)
        .expect("write embedded migration table");
}

fn embedded_names(dir: &Path, prefix: &str, keep: impl Fn(&str) -> bool) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read migration directory")
        .map(|entry| entry.expect("read migration directory entry"))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| keep(name))
        .map(|name| format!("{prefix}{name}"))
        .collect()
}

fn is_sql(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "sql")
}
