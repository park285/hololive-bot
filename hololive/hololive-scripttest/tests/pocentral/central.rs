use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{ErrorKind, Write as _};
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};

use hololive_scripttest::{Cmd, Harness, Output, exists, path, read, root, succeeds, write};

pub const OLD_REVISION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const NEW_REVISION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const CHANGE: &str = "20261003T000000Z";
const RUN_TIMEOUT: Duration = Duration::from_secs(60);
pub const PRIMARY_HOST: &str = "holo-postgres";
const PRIMARY_DB: &str = "hololive";
pub const MODE_PREFLIGHT: &str = "preflight";
pub const MODE_QUIESCE: &str = "quiesce";
pub const MODE_RESUME: &str = "resume";
pub const ROOTFS_MANIFEST: &str = "rootfs-manifest.json";
pub const COLLECTOR_MANIFEST: &str = "collector-manifest.json";
pub const OLD_ID: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const NEW_ID: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

pub type Slots = HashMap<String, HashMap<String, String>>;

pub struct Source {
    pub central: String,
    pub slots: Slots,
}

pub fn load() -> &'static Source {
    static SOURCE: OnceLock<Source> = OnceLock::new();
    SOURCE.get_or_init(load_source)
}

fn load_source() -> Source {
    let central = read(path("scripts/deploy/lib/po-central-remote.sh"));
    let table = read(path("scripts/deploy/lib/collector-slots.tsv"));
    let rows: Vec<&str> = table.trim().lines().collect();
    let header: Vec<&str> = rows[0].split('\t').collect();
    let slots = rows[1..]
        .iter()
        .map(|row| {
            let fields: Vec<&str> = row.split('\t').collect();
            assert!(
                fields.len() == header.len(),
                "collector-slots.tsv row width differs from its header"
            );
            let slot = header
                .iter()
                .zip(&fields)
                .map(|(name, field)| ((*name).to_owned(), (*field).to_owned()))
                .collect();
            (fields[0].to_owned(), slot)
        })
        .collect();
    Source { central, slots }
}

pub fn slot_field<'s>(slots: &'s Slots, slot: &str, field: &str) -> &'s str {
    &slots[slot][field]
}

fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1))
}

#[track_caller]
pub fn function<'t>(text: &'t str, name: &str) -> &'t str {
    let header = format!("{name}() {{\n");
    let start = line_starts(text)
        .find(|&i| text[i..].starts_with(&header))
        .unwrap_or_else(|| panic!("function {name} not found"));
    let body = start + header.len();
    let close = text[body - 1..]
        .find("\n}")
        .unwrap_or_else(|| panic!("function {name} not found"));
    &text[start..body - 1 + close + 2]
}

fn header_name_len(line: &str) -> Option<usize> {
    let name_len = line
        .bytes()
        .take_while(|b| b.is_ascii_lowercase() || *b == b'_')
        .count();
    (name_len > 0 && line[name_len..].starts_with("() {\n")).then_some(name_len)
}

pub fn named_functions(text: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut pos = 0;
    while let Some((start, name_len)) = line_starts(text)
        .filter(|&i| i >= pos)
        .find_map(|i| header_name_len(&text[i..]).map(|len| (i, len)))
    {
        let body = start + name_len + "() {\n".len();
        let Some(close) = text[body..].find("\n}") else {
            break;
        };
        pos = body + close + 2;
        found.push((&text[start..start + name_len], &text[start..pos]));
    }
    found
}

#[track_caller]
pub fn between<'t>(text: &'t str, from: &str, to: &str) -> &'t str {
    let start = text
        .find(from)
        .unwrap_or_else(|| panic!("anchor {from:?} not found"));
    if to.is_empty() {
        return &text[start..];
    }
    let end = text
        .find(to)
        .unwrap_or_else(|| panic!("anchor {to:?} not found"));
    &text[start..end]
}

pub fn slot_preamble(h: &Harness, slot: &str) -> String {
    let out = h.bash(
        &Cmd::new(r#". "$SCRIPTTEST_ROOT/scripts/deploy/lib/collector-slots.sh"; collector_slot_preamble "$1""#)
            .arg(slot),
    );
    succeeds(&format!("slot preamble {slot}"), &out);
    out.stdout
}

pub fn run(h: &Harness, body: &str, state: &Path, fixture_case: &str) -> Output {
    run_with_args(
        h,
        body,
        &[
            state.as_os_str(),
            OsStr::new(fixture_case),
            root().as_os_str(),
        ],
    )
}

fn drain<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> JoinHandle<String> {
    let mut pipe = pipe.expect("fixture pipe");
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).expect("read fixture output");
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

fn feed(child: &mut Child, body: &str) -> JoinHandle<()> {
    let mut stdin = child.stdin.take().expect("fixture stdin");
    let body = body.to_owned();
    std::thread::spawn(move || match stdin.write_all(body.as_bytes()) {
        Err(err) if err.kind() != ErrorKind::BrokenPipe => panic!("feed fixture: {err}"),
        _ => {}
    })
}

fn wait_within(child: &mut Child, deadline: Instant) -> Option<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.try_wait().expect("wait for fixture") {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn run_with_args(h: &Harness, body: &str, args: &[&OsStr]) -> Output {
    let fixture_case = args[1].to_string_lossy().into_owned();
    let mut child = Command::new("setsid")
        .arg("bash")
        .arg("-s")
        .arg("--")
        .args(args)
        .current_dir(root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start fixture");
    h.track_group(child.id());
    let feeder = feed(&mut child, body);
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = wait_within(&mut child, Instant::now() + RUN_TIMEOUT);
    let Some(status) = status else {
        if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
            kill_process_group(group, Signal::KILL).ok();
        }
        child.wait().ok();
        panic!("{fixture_case}: fixture did not finish within {RUN_TIMEOUT:?}");
    };
    feeder.join().expect("feed fixture");
    Output {
        stdout: stdout.join().expect("fixture stdout"),
        stderr: stderr.join().expect("fixture stderr"),
        exit_code: status
            .code()
            .unwrap_or_else(|| -status.signal().unwrap_or(1)),
    }
}

#[track_caller]
pub fn require(ok: bool, message: &str, r: &Output) {
    assert!(ok, "{message}\n{r}");
}

struct ProofCase {
    name: &'static str,
    host: &'static str,
    port: &'static str,
    database: &'static str,
    success: bool,
    queries: bool,
}

const fn proof(
    name: &'static str,
    endpoint: (&'static str, &'static str, &'static str),
    outcome: (bool, bool),
) -> ProofCase {
    ProofCase {
        name,
        host: endpoint.0,
        port: endpoint.1,
        database: endpoint.2,
        success: outcome.0,
        queries: outcome.1,
    }
}

const PROOF_CASES: [ProofCase; 10] = [
    proof("direct", (PRIMARY_HOST, "5432", PRIMARY_DB), (true, true)),
    proof(
        "other_pooler",
        ("other-pooler", "6000", PRIMARY_DB),
        (false, false),
    ),
    proof(
        "foreign",
        ("other-postgres", "5432", PRIMARY_DB),
        (false, false),
    ),
    proof(
        "wrong_port",
        (PRIMARY_HOST, "6000", PRIMARY_DB),
        (false, false),
    ),
    proof(
        "wrong_database",
        (PRIMARY_HOST, "5432", "other"),
        (false, false),
    ),
    proof(
        "socket_override",
        (PRIMARY_HOST, "5432", PRIMARY_DB),
        (false, false),
    ),
    proof(
        "ambiguous_host",
        (PRIMARY_HOST, "5432", PRIMARY_DB),
        (false, false),
    ),
    proof(
        "query_failure",
        (PRIMARY_HOST, "5432", PRIMARY_DB),
        (false, true),
    ),
    proof(
        "writable_proof",
        (PRIMARY_HOST, "5432", PRIMARY_DB),
        (false, true),
    ),
    proof(
        "wrong_checksum",
        (PRIMARY_HOST, "5432", PRIMARY_DB),
        (false, true),
    ),
];

const LEDGER_TRANSPORT: [(&str, &str); 8] = [
    ("--network", "none"),
    (
        "--volume",
        "hololive-bot_holo-pg-admin-socket:/var/run/postgresql:ro",
    ),
    ("--env", "PGHOST=/var/run/postgresql"),
    ("--env", "PGPORT=5432"),
    ("--env", "PGUSER=hololive_migrator"),
    (
        "--env",
        "PGOPTIONS=-c default_transaction_read_only=on -c statement_timeout=30s -c lock_timeout=3s",
    ),
    ("-v", "ON_ERROR_STOP=1"),
    ("-f", "-"),
];

fn proof_env(c: &ProofCase) -> String {
    let mut env = format!(
        "POSTGRES_HOST={}\nPOSTGRES_PORT={}\nPOSTGRES_DB={}\n",
        c.host, c.port, c.database
    );
    match c.name {
        "socket_override" => env.push_str("POSTGRES_SOCKET_PATH=/other\n"),
        "ambiguous_host" => env.push_str("POSTGRES_HOST=other\n"),
        _ => {}
    }
    env
}

fn lease_migration_proof(h: &Harness, setup: &str, c: &ProofCase) {
    let state = h.temp_dir();
    write(state.join("collector.env"), proof_env(c));
    let r = run(
        h,
        &format!("{setup}\nrequire_collector_lease_migration applied\n"),
        &state,
        c.name,
    );
    let label = c.name;
    require(
        (r.exit_code == 0) == c.success,
        &format!("{label}: primary route proof outcome"),
        &r,
    );
    let query_args = state.join("query-args");
    require(
        exists(&query_args) == c.queries,
        &format!("{label}: query only after route validation"),
        &r,
    );
    if !c.queries {
        return;
    }
    let text = read(&query_args);
    let args: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .collect();
    for (flag, value) in LEDGER_TRANSPORT {
        let found = args.windows(2).any(|w| w[0] == flag && w[1] == value);
        require(
            found,
            &format!("{label}: private read-only ledger transport {value}"),
            &r,
        );
    }
}

#[test]
fn lease_migration_proof_queries_only_the_private_primary_route() {
    let h = Harness::new();
    let s = load();
    let setup = [
        super::fixture::PROOF_SETUP,
        function(&s.central, "collector_database_endpoint"),
        function(&s.central, "require_collector_lease_migration"),
    ]
    .join("\n");
    for c in &PROOF_CASES {
        lease_migration_proof(&h, &setup, c);
    }
}

type EndpointCase = (&'static str, &'static str, &'static str, bool);

const ENDPOINT_CASES: [EndpointCase; 6] = [
    ("c", PRIMARY_HOST, "5432", true),
    ("c", "other-pooler", "6000", false),
    ("c", "foreign", "5432", false),
    ("b", "100.100.1.8", "5433", true),
    ("b", "100.100.1.8", "6001", false),
    ("b", "100x100x1x8", "5433", false),
];

#[test]
fn post_activation_endpoint_accepts_only_the_slot_primary() {
    let h = Harness::new();
    let s = load();
    for (slot, host, port, accepted) in ENDPOINT_CASES {
        let state = h.temp_dir();
        write(
            state.join("collector.env"),
            format!("POSTGRES_HOST={host}\nPOSTGRES_PORT={port}\nPOSTGRES_DB=hololive\n"),
        );
        let body = format!(
            "{}\n{}\n\nslot={slot}\n{}\nrequire_collector_database_endpoint\n",
            super::fixture::PROOF_SETUP,
            function(&s.central, "collector_database_endpoint"),
            function(&s.central, "require_collector_database_endpoint"),
        );
        let r = run(&h, &body, &state, "endpoint");
        require(
            (r.exit_code == 0) == accepted,
            &format!("{slot}/{host}:{port}: post-activation database endpoint"),
            &r,
        );
    }
}

type ResumePathCase = (&'static str, &'static str, bool);

const RESUME_PATH_CASES: [ResumePathCase; 3] = [
    ("card-po", CHANGE, true),
    ("po", CHANGE, false),
    ("card-po", "20261002T000000Z", false),
];

#[test]
fn resume_requires_its_own_card_backup_and_staging() {
    let h = Harness::new();
    let s = load();
    let prefix = between(&s.central, "", "install -d -m 0755 /run/lock");
    for slot in ["c", "b"] {
        let remote = slot_field(&s.slots, slot, "root");
        let preamble = slot_preamble(&h, slot);
        for (backup_prefix, staged_at, accepted) in RESUME_PATH_CASES {
            let args = [
                slot.to_owned(),
                MODE_RESUME.to_owned(),
                format!("{remote}/po-staging-{staged_at}"),
                format!("{remote}/backups/{backup_prefix}-{slot}-{CHANGE}"),
                NEW_REVISION.to_owned(),
                "6.0.1".to_owned(),
                "-".to_owned(),
            ];
            let body = format!("{preamble}set -- {}\n{prefix}", args.join(" "));
            let r = run(&h, &body, root(), "paths");
            require(
                (r.exit_code == 0) == accepted,
                &format!(
                    "{slot}/{backup_prefix}/{staged_at}: W2 resume requires its card backup and staging"
                ),
                &r,
            );
        }
    }
}
