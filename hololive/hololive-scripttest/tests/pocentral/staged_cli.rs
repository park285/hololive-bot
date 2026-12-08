use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use hololive_scripttest::{
    Cmd, Harness, Output, exists, path, read, remove, succeeds, symlink, write,
};

use super::central::{
    CHANGE, COLLECTOR_MANIFEST, MODE_PREFLIGHT, MODE_QUIESCE, MODE_RESUME, NEW_ID, NEW_REVISION,
    OLD_ID, OLD_REVISION, ROOTFS_MANIFEST, require, run,
};
use super::fixture::STAGED_ENTRY;
use super::matrix::now_unix;
use super::transfer::{copy_file, digest, files_under, sums};

pub const TOOL_REVISION: &str = "0000000000000000000000000000000000000001";
pub const OWNER_WINDOW: &str = "11111111111111111111111111111111";
pub const ORIGIN_DIGEST: &str = "2222222222222222222222222222222222222222222222222222222222222222";
pub const VERSION_NAME: &str = "hololive/hololive-api/VERSION";
pub const W2_ISSUER: &str =
    "sha256:9999999999999999999999999999999999999999999999999999999999999999";
pub const TRANSPORT_LIST: [&str; 7] = [
    "source-files.sha256",
    ROOTFS_MANIFEST,
    COLLECTOR_MANIFEST,
    "image-id",
    "collector-image-id",
    "image.tar.sha256",
    "collector-image.tar.sha256",
];
pub const MIGRATION_SOURCES: [&str; 2] = [
    "hololive/hololive-api/scripts/migrations/002_epoch4_fixture.sql",
    "hololive/hololive-api/scripts/migrations/contracts/002_epoch4_fixture.sql",
];
pub const COORDINATOR_FILES: [&str; 6] = [
    "scripts/deploy/po-central-cutover.sh",
    "scripts/deploy/lib/source-revision.sh",
    "scripts/deploy/lib/po-central-remote.sh",
    "scripts/deploy/lib/collector-slots.sh",
    "scripts/deploy/lib/collector-slots.tsv",
    "scripts/deploy/lib/migration-receipts.sh",
];
pub const REPLACED_GRANT_FLOCK: &str = r#"flock() { python3 -c "import sys; p = sys.argv[1]; open(p + '.new', 'w').write(open(p).read().replace(' quiesce ', ' quiesce ').rsplit(' ', 1)[0] + ' 9999999999\n')" "$state/b.current-grant" && chmod 600 "$state/b.current-grant.new" && mv -f "$state/b.current-grant.new" "$state/b.current-grant"; }
export -f flock
"#;
pub const SWAP_FIFO_HEAD: &str = r#"swap_resume_fifo() { if [[ "$*" == *swap-resume-grant* ]]; then local line; line="$(cat -- "$state/swap-resume-grant")"; rm -f -- "$state/swap-resume-grant"; mkfifo -- "$state/swap-resume-grant"; "#;
pub const SWAP_HOLDING_WRITER: &str =
    r#"exec 7<>"$state/swap-resume-grant"; printf "%s\n" "$line" >&7; "#;
pub const VERIFY_PAIR_ANCHOR: &str = r#"bash "${tool_root"#;

pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn copy_tree(from: &Path, to: &Path) {
    for rel in files_under(from) {
        copy_file(from.join(&rel), to.join(&rel));
    }
}

pub fn lines(path: impl AsRef<Path>) -> Vec<String> {
    let path = path.as_ref();
    if !exists(path) {
        return Vec::new();
    }
    let text = read(path);
    text.strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

pub fn sources_with_version() -> Vec<&'static str> {
    std::iter::once(VERSION_NAME)
        .chain(MIGRATION_SOURCES)
        .collect()
}

#[derive(Default)]
pub struct GrantSpec {
    pub mode: &'static str,
    pub window: String,
    pub issuer: &'static str,
    pub tool: String,
    pub stage: &'static str,
    pub expires: i64,
}

pub fn or_default<'v>(value: &'v str, fallback: &'v str) -> &'v str {
    if value.is_empty() { fallback } else { value }
}

pub type AuthorityCase = (&'static str, Option<GrantSpec>);

pub fn authority_cases() -> [AuthorityCase; 6] {
    let three = "3".repeat(32);
    let wrong_tool = "e".repeat(40);
    [
        ("no-grant", None),
        (
            "old-window",
            Some(GrantSpec {
                mode: MODE_QUIESCE,
                window: three,
                ..GrantSpec::default()
            }),
        ),
        (
            "expired",
            Some(GrantSpec {
                mode: MODE_QUIESCE,
                expires: 1,
                ..GrantSpec::default()
            }),
        ),
        (
            "wrong-phase",
            Some(GrantSpec {
                mode: MODE_RESUME,
                ..GrantSpec::default()
            }),
        ),
        (
            "wrong-tool",
            Some(GrantSpec {
                mode: MODE_QUIESCE,
                tool: wrong_tool,
                ..GrantSpec::default()
            }),
        ),
        (
            "wrong-W2-payload",
            Some(GrantSpec {
                mode: MODE_QUIESCE,
                issuer: OLD_ID,
                ..GrantSpec::default()
            }),
        ),
    ]
}

pub struct StagedCli {
    pub h: Harness,
    pub state: PathBuf,
    pub tool: PathBuf,
    pub candidate: PathBuf,
    pub archive: PathBuf,
    pub version_file: PathBuf,
    pub seal: String,
    pub expiry: i64,
    pub consumed: i64,
}

impl StagedCli {
    pub fn new() -> Self {
        let h = Harness::new();
        let state = h.temp_dir();
        fs::set_permissions(&state, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .expect("chmod receipt directory");
        let candidate = state.join("candidate");
        let mut s = Self {
            tool: state.join("coordinator"),
            version_file: candidate.join(VERSION_NAME),
            archive: state.join("arm64"),
            candidate,
            state,
            h,
            seal: String::new(),
            expiry: now_unix() + 7200,
            consumed: 0,
        };
        s.write_checkouts();
        s.write_archive();
        s.reseal();
        s.write_window();
        s
    }

    pub fn write_checkouts(&self) {
        for name in COORDINATOR_FILES {
            copy_file(path(name), self.tool.join(name));
        }
        write(&self.version_file, "19.2.1\n");
        write(
            self.candidate.join("scripts/deploy/po-central-files.txt"),
            format!("{VERSION_NAME}\n"),
        );
        let migrations = self
            .candidate
            .join("hololive/hololive-api/scripts/migrations");
        write(
            migrations.join("manifest.txt"),
            "1 001_schema_epoch4_baseline.sql\n2 002_epoch4_fixture.sql\n",
        );
        for name in [
            "001_schema_epoch4_baseline.sql",
            "002_epoch4_fixture.sql",
            "contracts/002_epoch4_fixture.sql",
        ] {
            write(migrations.join(name), format!("SELECT '{name}';\n"));
        }
        copy_tree(&self.tool, &self.state.join("objects/coordinator"));
        copy_tree(&self.candidate, &self.state.join("objects/candidate"));
    }

    pub fn write_archive(&self) {
        write(
            self.archive.join("source-files.sha256"),
            sums(&self.candidate, &sources_with_version()),
        );
        for (prefix, manifest) in [("", ROOTFS_MANIFEST), ("collector-", COLLECTOR_MANIFEST)] {
            let name = format!("{prefix}image.tar");
            write(self.archive.join(&name), &name);
            write(
                self.archive.join(format!("{name}.sha256")),
                sums(&self.archive, &[&name]),
            );
            write(
                self.archive.join(format!("{prefix}image-id")),
                format!("{NEW_ID}\n"),
            );
            write(
                self.archive.join(manifest),
                format!(r#"{{"source_revision": "{NEW_REVISION}", "architecture": "arm64"}}"#),
            );
        }
    }

    pub fn write_window(&self) {
        let w2 = self.state.join("w2");
        write(w2.join("collector-image-id"), format!("{OLD_ID}\n"));
        write(w2.join("image-id"), format!("{W2_ISSUER}\n"));
        write(
            w2.join(COLLECTOR_MANIFEST),
            format!(r#"{{"source_revision": "{OLD_REVISION}", "go": {{"goarch": "arm64"}}}}"#),
        );
        write(
            w2.join(ROOTFS_MANIFEST),
            format!(r#"{{"source_revision": "{OLD_REVISION}", "architecture": "arm64"}}"#),
        );
        write(
            self.path("b.window-clear"),
            format!("IRIS_WINDOW_CLEAR {NEW_REVISION}\n"),
        );
        write(
            self.path("c.accepted"),
            format!("{NEW_REVISION} {}\n", self.seal),
        );
        self.stage_receipt(CHANGE, &self.seal);
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.state.join(name)
    }

    pub fn transport(&self) -> PathBuf {
        self.archive.join("transport-files.sha256")
    }

    pub fn reseal(&mut self) {
        write(self.transport(), sums(&self.archive, &TRANSPORT_LIST));
        self.seal = digest(self.transport());
    }

    pub fn stage_receipt(&self, stage: &str, seal: &str) {
        write(
            self.path(&format!("b.stage.{stage}.finished")),
            format!("{NEW_REVISION} {seal} {stage}\n"),
        );
    }

    pub fn grant_line(&self, g: &GrantSpec, mode: &str) -> String {
        let expires = if g.expires == 0 {
            self.expiry
        } else {
            g.expires
        };
        [
            "PO_B_PAIR_V1 iris-seoul",
            or_default(&g.window, OWNER_WINDOW),
            mode,
            or_default(g.stage, CHANGE),
            or_default(&g.tool, TOOL_REVISION),
            NEW_REVISION,
            &self.seal,
            OLD_REVISION,
            OLD_ID,
            or_default(g.issuer, W2_ISSUER),
            ORIGIN_DIGEST,
            &expires.to_string(),
        ]
        .join(" ")
            + "\n"
    }

    pub fn grant(&self, g: &GrantSpec) {
        write(self.path("grant.tmp"), self.grant_line(g, g.mode));
        fs::rename(self.path("grant.tmp"), self.path("b.current-grant")).expect("publish grant");
        write(
            self.path("prepared-resume-grant"),
            self.grant_line(g, MODE_RESUME),
        );
    }

    pub fn grant_mode(&self, mode: &'static str) {
        self.grant(&GrantSpec {
            mode,
            ..GrantSpec::default()
        });
    }

    pub fn grant_expiring(&self, mode: &'static str, expires: i64) {
        self.grant(&GrantSpec {
            mode,
            expires,
            ..GrantSpec::default()
        });
    }

    pub fn run(&self, prefix: &str, mode: &str) -> Output {
        run(
            &self.h,
            &format!("{prefix}{STAGED_ENTRY}"),
            &self.state,
            mode,
        )
    }

    #[track_caller]
    pub fn untouched(&self, r: &Output, message: &str) {
        require(
            r.exit_code != 0
                && !exists(self.path("calls"))
                && exists(self.path("b.current-grant"))
                && !exists(self.path(&format!("b.quiesce.{CHANGE}.requested"))),
            message,
            r,
        );
    }

    #[track_caller]
    pub fn no_ssh(&self, r: &Output, message: &str) {
        require(r.exit_code != 0 && !exists(self.path("calls")), message, r);
    }

    pub fn nlink(path: &Path) -> u64 {
        fs::symlink_metadata(path)
            .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
            .nlink()
    }

    pub fn both_modes(&self, prefix: &str, message: &str) {
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            self.untouched(&self.run(prefix, mode), &format!("{mode}: {message}"));
        }
    }

    pub fn refuses_without_authority(&self) {
        for (reason, grant) in authority_cases() {
            if let Some(grant) = grant {
                self.grant(&grant);
            }
            self.no_ssh(
                &self.run("", MODE_QUIESCE),
                &format!("{reason} has no SSH authority"),
            );
        }
        self.grant_mode(MODE_QUIESCE);
        self.refuses_nested_checkouts();
        self.refuses_diverging_blobs();
        self.refuses_foreign_or_drifted_archive();
    }

    pub fn refuses_nested_checkouts(&self) {
        for (root, variable) in [(&self.tool, "tool_root"), (&self.candidate, "product_root")] {
            let nested = root.join("tmp/ignored");
            let objects = self
                .state
                .join("objects")
                .join(root.file_name().expect("checkout name"));
            copy_tree(&objects, &nested);
            let prefix = format!("{variable}={}\n", shq(&nested.to_string_lossy()));
            self.no_ssh(
                &self.run(&prefix, MODE_QUIESCE),
                &format!("ignored nested {variable} is not the checkout"),
            );
        }
    }

    pub fn refuses_diverging_blobs(&self) {
        for path in [
            self.tool.join("scripts/deploy/po-central-cutover.sh"),
            self.tool.join("scripts/deploy/lib/source-revision.sh"),
            self.version_file.clone(),
            self.candidate.join("scripts/deploy/po-central-files.txt"),
        ] {
            let original = read(&path);
            write(&path, format!("{original}\n"));
            let name = path.file_name().expect("file name").to_string_lossy();
            self.no_ssh(
                &self.run("", MODE_QUIESCE),
                &format!("diverging Git blob rejected: {name}"),
            );
            write(&path, original);
        }
    }

    pub fn refuses_foreign_or_drifted_archive(&self) {
        self.stage_receipt(CHANGE, &"d".repeat(64));
        self.no_ssh(
            &self.run("", MODE_QUIESCE),
            "foreign archive seal refused locally",
        );
        self.stage_receipt(CHANGE, &self.seal);
        write(self.archive.join("image.tar"), "unaccepted archive");
        self.no_ssh(
            &self.run("", MODE_QUIESCE),
            "locally drifted archive refused before SSH",
        );
        write(self.archive.join("image.tar"), "image.tar");
    }

    pub fn refuses_remote_rejected_checksum_line(&mut self) {
        let issuer_sum = self.archive.join("image.tar.sha256");
        let (good_issuer_sum, good_transport, good_seal) =
            (read(&issuer_sum), read(self.transport()), self.seal.clone());
        write(
            &issuer_sum,
            good_issuer_sum.replace("  image.tar", "  ./image.tar"),
        );
        self.reseal();
        self.stage_receipt(CHANGE, &self.seal);
        self.grant_mode(MODE_QUIESCE);
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            let prefix = if mode == MODE_PREFLIGHT {
                "deploy_approval=false\n"
            } else {
                ""
            };
            let r = self.run(prefix, mode);
            require(
                r.exit_code != 0
                    && !exists(self.path("calls"))
                    && exists(self.path("b.current-grant")),
                &format!(
                    "{mode} refuses a checksum line the remote rejects before consuming the grant"
                ),
                &r,
            );
        }
        write(&issuer_sum, good_issuer_sum);
        write(self.transport(), good_transport);
        self.seal = good_seal;
        self.stage_receipt(CHANGE, &self.seal);
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.state)
            .expect("read state")
            .map(|e| {
                e.expect("state entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    pub fn preflight_and_grant_lock(&self) {
        self.grant_mode(MODE_QUIESCE);
        let before = self.names();
        let checked = self.run("deploy_approval=false\n", MODE_PREFLIGHT);
        require(
            checked.exit_code == 0
                && !exists(self.path("calls"))
                && self.names() == before
                && Self::nlink(&self.path("b.current-grant")) == 1,
            "preflight runs the quiesce checks without SSH or grant consumption",
            &checked,
        );
        let receipt_arg = format!(
            "receipt_arg={}/\ndeploy_approval=false\n",
            shq(&self.state.to_string_lossy())
        );
        self.no_ssh(
            &self.run(&receipt_arg, MODE_PREFLIGHT),
            "preflight refuses the receipt path that quiesce refuses",
        );
        self.refuses_concurrent_publication();
        let replaced = self.run(REPLACED_GRANT_FLOCK, MODE_QUIESCE);
        require(
            replaced.exit_code != 0
                && !exists(self.path("calls"))
                && Self::nlink(&self.path("b.current-grant")) == 1
                && !exists(self.path(&format!("b.quiesce.{CHANGE}.requested")))
                && !exists(self.path(&format!("b.{OWNER_WINDOW}.quiesce.used"))),
            "a grant replaced before the lock is revalidated and left unconsumed",
            &replaced,
        );
    }

    pub fn refuses_concurrent_publication(&self) {
        let held = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.path("receipts.lock"))
            .expect("open receipts.lock");
        held.lock().expect("flock");
        let r = self.run("", MODE_QUIESCE);
        drop(held);
        self.untouched(&r, "grant consumption refuses a concurrent publication");
    }

    pub fn refuses_unstable_inputs(&self) {
        self.grant_mode(MODE_QUIESCE);
        self.refuses_symlinked_archive();
        self.grant_expiring(MODE_QUIESCE, now_unix() + 300);
        self.both_modes("", "refuses a quiesce grant that expires before b resume");
        self.grant_mode(MODE_QUIESCE);
        let earlier = read(self.path("prepared-resume-grant"));
        self.grant_expiring(MODE_QUIESCE, self.expiry + 60);
        write(self.path("prepared-resume-grant"), earlier);
        self.both_modes(
            "",
            "refuses a stale prepared resume grant before anything stops",
        );
        let missing = format!(
            "resume_grant_arg={}\n",
            shq(&self.path("absent-resume-grant").to_string_lossy())
        );
        self.both_modes(
            &missing,
            "refuses a missing prepared resume grant before anything stops",
        );
        self.grant_mode(MODE_QUIESCE);
        self.refuses_one_shot_resume_grant();
        self.grant_expiring(MODE_QUIESCE, now_unix() + 4500);
        self.no_ssh(
            &self.run("deploy_approval=false\n", MODE_PREFLIGHT),
            "preflight keeps time to stop d before b quiesce consumes the grant",
        );
        self.grant_expiring(MODE_QUIESCE, now_unix() + 3603);
        let r = self.run(
            "sync() { sleep 4; command sync \"$@\"; }\nexport -f sync\n",
            MODE_QUIESCE,
        );
        self.untouched(
            &r,
            "quiesce rechecks the one-hour floor after a slow sync and before consuming the grant",
        );
        require(
            !exists(self.path(&format!("b.{OWNER_WINDOW}.quiesce.used"))),
            "a refused quiesce leaves the window unused",
            &r,
        );
    }

    pub fn refuses_symlinked_archive(&self) {
        let tarball = self.archive.join("image.tar");
        let elsewhere = self.archive.join("elsewhere/image.tar");
        copy_file(&tarball, &elsewhere);
        remove(&tarball);
        symlink(&elsewhere, &tarball);
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            let r = self.run("", mode);
            require(
                r.exit_code != 0
                    && !exists(self.path("calls"))
                    && exists(self.path("b.current-grant")),
                &format!("{mode} refuses a symlinked archive that resume would rehash"),
                &r,
            );
        }
        remove(&tarball);
        fs::rename(&elsewhere, &tarball).expect("restore archive");
        remove(elsewhere.parent().expect("elsewhere dir"));
    }

    pub fn feed_fifo(fifo: PathBuf, grant: String) -> mpsc::Receiver<std::io::Result<()>> {
        let (fed, result) = mpsc::channel();
        std::thread::spawn(move || {
            let outcome = fs::OpenOptions::new()
                .write(true)
                .open(&fifo)
                .and_then(|mut pipe| pipe.write_all(grant.as_bytes()));
            fed.send(outcome).ok();
        });
        result
    }

    pub fn refuses_one_shot_resume_grant(&self) {
        let fifo = self.path("resume-grant.fifo");
        succeeds(
            "mkfifo",
            &self.h.bash(&Cmd::new(r#"mkfifo -m 600 "$1""#).arg(&fifo)),
        );
        let grant = read(self.path("prepared-resume-grant"));
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            let fed = Self::feed_fifo(fifo.clone(), grant.clone());
            let prefix = format!("resume_grant_arg={}\n", shq(&fifo.to_string_lossy()));
            let r = self.run(&prefix, mode);
            let drain = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo)
                .expect("drain fifo");
            if let Ok(Err(err)) = fed.recv_timeout(Duration::from_secs(5)) {
                assert!(err.kind() == ErrorKind::BrokenPipe, "feed fifo: {err}");
            }
            drop(drain);
            self.untouched(
                &r,
                &format!("{mode} refuses a one-shot resume grant that step 5 could not read again"),
            );
        }
        remove(&fifo);
    }

    pub fn refuses_swapped_resume_grant(&self) {
        self.grant_mode(MODE_QUIESCE);
        let swapped = self.path("swap-resume-grant");
        copy_file(self.path("prepared-resume-grant"), &swapped);
        for (writer, label) in [
            (SWAP_HOLDING_WRITER, "holding the right line"),
            ("", "without a writer"),
        ] {
            let swap = [
                SWAP_FIFO_HEAD,
                writer,
                "fi; }\n",
                "python3() { swap_resume_fifo \"$@\"; command python3 \"$@\"; }\n",
                "export -f swap_resume_fifo python3\nresume_grant_arg=",
                &shq(&swapped.to_string_lossy()),
                "\n",
            ]
            .concat();
            for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
                let r = self.run(&swap, mode);
                self.untouched(
                    &r,
                    &format!("{mode} refuses a resume grant path that turns into a FIFO {label}"),
                );
                require(
                    r.stderr
                        .contains("prepared resume grant must be a regular file"),
                    "refused for the FIFO itself",
                    &r,
                );
                remove(&swapped);
                copy_file(self.path("prepared-resume-grant"), &swapped);
            }
        }
        self.preflight_keeps_grant_out_of_argv();
        remove(&swapped);
    }

    pub fn preflight_keeps_grant_out_of_argv(&self) {
        let argv_log = self.path("python-argv");
        let prefix = [
            r#"python3() { printf "%s\n" "$*" >> "#,
            &shq(&argv_log.to_string_lossy()),
            r#"; command python3 "$@"; }"#,
            "\nexport -f python3\ndeploy_approval=false\n",
        ]
        .concat();
        let accepted = self.run(&prefix, MODE_PREFLIGHT);
        require(
            accepted.exit_code == 0
                && exists(&argv_log)
                && !read(&argv_log).contains(read(self.path("prepared-resume-grant")).trim()),
            "preflight compares the resume grant without passing its bytes as process arguments",
            &accepted,
        );
        remove(&argv_log);
    }

    pub fn refuses_moved_archive_and_used_window(&self) {
        let moved = self.path("arm64-real");
        fs::rename(&self.archive, &moved).expect("move archive");
        symlink(&moved, &self.archive);
        for mode in [MODE_PREFLIGHT, MODE_QUIESCE] {
            let r = self.run("", mode);
            require(
                r.exit_code != 0
                    && !exists(self.path("calls"))
                    && exists(self.path("b.current-grant")),
                &format!("{mode} refuses a symlinked arm64 directory"),
                &r,
            );
        }
        remove(&self.archive);
        fs::rename(&moved, &self.archive).expect("restore archive");
        let used = self.path(&format!("b.{OWNER_WINDOW}.quiesce.used"));
        write(&used, "earlier stage\n");
        self.both_modes(
            "",
            "refuses a window already used by another stage without marking this stage",
        );
        remove(&used);
    }
}

#[test]
fn staged_pair_cli_consumes_only_verified_grants_before_ssh() {
    let mut s = StagedCli::new();
    s.refuses_without_authority();
    s.refuses_remote_rejected_checksum_line();
    s.preflight_and_grant_lock();
    s.refuses_unstable_inputs();
    s.refuses_swapped_resume_grant();
    s.refuses_moved_archive_and_used_window();
    s.lost_transport_blocks_retry();
    let expected = s.consumes_each_grant_once();
    s.rollback_needs_its_own_approval(&expected);
    s.verify_pair_judges_before_any_stop();
}
