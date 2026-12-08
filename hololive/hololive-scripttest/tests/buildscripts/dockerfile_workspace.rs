use hololive_scripttest::{path, read};

const DOCKERFILES: [&str; 2] = [
    "hololive/hololive-collector/Dockerfile",
    "hololive/hololive-collector/Dockerfile.po-sandbox",
];

const DOCKERIGNORES: [&str; 2] = [
    "hololive/hololive-collector/Dockerfile.dockerignore",
    "hololive/hololive-collector/Dockerfile.po-sandbox.dockerignore",
];

fn workspace_members() -> Vec<String> {
    let raw = read(path("Cargo.toml"));
    let mut members = Vec::new();
    let mut in_members = false;
    for line in raw.split('\n') {
        let trimmed = line.trim();
        if !in_members {
            in_members = trimmed == "members = [";
            continue;
        }
        if trimmed == "]" {
            return members;
        }
        let entry = trimmed
            .strip_suffix(',')
            .unwrap_or(trimmed)
            .trim_matches('"');
        if !entry.is_empty() {
            members.push(entry.to_owned());
        }
    }
    panic!("Cargo.toml [workspace] members block did not terminate");
}

fn missing_line(rel: &str, want: &str) -> Option<String> {
    let raw = read(path(rel));
    let found = raw.split('\n').any(|line| line.trim() == want);
    (!found).then(|| format!("{rel} is missing line {want:?}"))
}

fn member_gaps(member: &str) -> Vec<String> {
    let copy_line = format!("COPY --link {member} ./{member}");
    let ignore_lines = [
        format!("!{member}/"),
        format!("!{member}/Cargo.toml"),
        format!("!{member}/src/"),
        format!("!{member}/src/**"),
    ];
    let copies = DOCKERFILES
        .iter()
        .filter_map(|dockerfile| missing_line(dockerfile, &copy_line));
    let ignores = DOCKERIGNORES.iter().flat_map(|dockerignore| {
        ignore_lines
            .iter()
            .filter_map(move |want| missing_line(dockerignore, want))
    });
    copies.chain(ignores).collect()
}

#[test]
fn rust_dockerfiles_include_all_workspace_members() {
    let members = workspace_members();
    assert!(
        !members.is_empty(),
        "expected at least one workspace member in Cargo.toml"
    );
    let gaps: Vec<String> = members.iter().flat_map(|m| member_gaps(m)).collect();
    assert!(gaps.is_empty(), "{}", gaps.join("\n"));
}
