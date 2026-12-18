use std::fs::{File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hololive_scripttest::{Cmd, Harness, exists, fails, path, read, remove, succeeds, symlink};

use super::sync_fixture::{
    SyncEnv, SyncHost, append_file, backups, chmod, commit, glob_prefix, head, overwrite,
    overwrite_text, podman_chown, put, run, same_file, short_head,
};
use super::sync_guards::{RUNTIME_PATHS, unreviewed_runtime_repo, user_write_acl};

const MIGRATOR_PATH: &str = "deploy/quadlet/hololive-bot/hololive-db-migrate.container";
const QUADLET_README: &str = "deploy/quadlet/README.md";

const PROTECTED_SNAPSHOT: &str = r#"cd "$1"
find etc-containers-systemd usr-local-libexec etc-systemd-system etc-nftables.d etc-stack-secrets run/hololive-bot \
  opt/current/{deploy/{postgres,nginx,topology},hololive/hololive-api/scripts/init-db,data,logs,backups,runtime-config,artifacts/worker-profile} \
  -type f ! -name hololive-db-migrate.container -printf '%p %i %m %U:%G %T@ %C@\n' -exec sha256sum {} + | LC_ALL=C sort"#;

const MIGRATOR_METADATA: &str = r#"stat -c '%i %u:%g %a %y %z' "$1" "$2""#;

const APPLICATION_ONLY: &[&str] = &["--application-only"];

const DRIFT_PATHS: &[&str] = &[
    "opt/current/deploy/postgres/pg_hba.conf",
    "opt/current/hololive/hololive-api/scripts/init-db/00-assert-pg19-runtime.sql",
    "etc-containers-systemd/hololive-bot/hololive-api.container",
    "etc-containers-systemd/hololive-bot/holo-postgres.container",
    "etc-containers-systemd/hololive-bot/hololive-alarm-worker.container",
    "etc-containers-systemd/hololive-bot/hololive-api.container.d/40-x-spaces.conf",
    "usr-local-libexec/hololive-bot/quadlet-prestart",
    "etc-nftables.d/admin-dashboard-ingress.nft",
];

type CoordinatorAttack = fn(&Harness, &SyncHost, &Path);

const COORDINATOR_ATTACKS: &[(&str, CoordinatorAttack)] = &[
    ("writable-parent", |h, _, entry| {
        run(
            h,
            None,
            "chmod",
            [
                Path::new("g+w"),
                entry.parent().expect("coordinator parent"),
            ],
        );
    }),
    ("nonroot-owner", |h, _, entry| podman_chown(h, "1", entry)),
    ("file-link", |h, host, entry| {
        run(h, None, "ln", [entry, host.at("alias").as_path()]);
    }),
    ("acl", |h, host, _| {
        user_write_acl(h, &host.at("usr-local-libexec/hololive-bot"));
    }),
];

fn protected_snapshot(h: &Harness, host: &SyncHost) -> String {
    let r = h.bash(&Cmd::new(PROTECTED_SNAPSHOT).arg(&host.0));
    succeeds("protected snapshot", &r);
    r.stdout
}

struct PoolWindow<'h> {
    e: SyncEnv<'h>,
    w1: PathBuf,
    w2: PathBuf,
    w1_host: SyncHost,
    card_host: SyncHost,
    source_repo: PathBuf,
}

impl<'h> PoolWindow<'h> {
    fn new(h: &'h Harness) -> Self {
        let e = SyncEnv::new(h);
        let base = unreviewed_runtime_repo(&e, "repo");
        let w1 = e.clone_tree(&base, "repo-pool");
        let migrator = read(base.join(MIGRATOR_PATH))
            .replace("\nExec=--schema-only\n", "\nExec=--configure-login-roles\n")
            .replace(
                " hololive-db-migrate schema\n",
                " hololive-db-migrate admin-bootstrap\n",
            );
        overwrite_text(w1.join(MIGRATOR_PATH), migrator);
        commit(h, &w1, "pool-window");

        let w1_host = e.host("host-pool", "1");
        e.syncs(&w1_host.with(&w1, &[]), "pool-window installation");
        stamp_pool_window_host(&w1_host);

        let w2 = e.clone_tree(&base, "repo-card");
        put(w2.join("hololive/hololive-api/VERSION"), "card release\n");
        put(w2.join("Cargo.toml"), "[workspace]\n");
        put(w2.join("Cargo.lock"), "version = 3\n");
        put(w2.join("Cargo.lock.bak"), "retained\n");
        commit(h, &w2, "writer-drain");

        Self {
            e,
            w1,
            w2,
            card_host: w1_host.clone(),
            w1_host,
            source_repo: PathBuf::new(),
        }
    }
}

fn stamp_pool_window_host(host: &SyncHost) {
    for path in RUNTIME_PATHS {
        put(
            host.at(&format!("opt/current/{path}/accepted")),
            "accepted runtime\n",
        );
    }
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    let times = FileTimes::new().set_accessed(old).set_modified(old);
    let mut stamped = glob_prefix(
        &host.at("opt/current/hololive/hololive-api/scripts/init-db"),
        "",
    );
    stamped.push(host.at("opt/current/deploy/postgres/pg_hba.conf"));
    for path in stamped {
        File::open(&path)
            .and_then(|file| file.set_times(times))
            .unwrap_or_else(|e| panic!("chtimes {}: {e}", path.display()));
    }
}

#[test]
fn sync_opt_application_only_and_source_only_publication() {
    let h = Harness::new();
    let mut p = PoolWindow::new(&h);
    p.assert_card_publication();

    let (installed, next) = p.prepare_source_only();
    p.assert_source_only_rejections(&installed, &next);
    p.assert_unsafe_coordinator_authority(&installed);
    p.assert_partial_publication(&installed, &next);
    p.assert_source_only_publication(&installed, &next);
    p.assert_application_only_drift();
}

impl PoolWindow<'_> {
    fn assert_card_publication(&mut self) {
        let h = self.e.h;
        let host = SyncHost(self.e.clone_tree(&self.w1_host.0, "host-card"));
        let before = protected_snapshot(h, &host);
        self.e.syncs(
            &host.with(&self.w2, APPLICATION_ONLY),
            "writer-drain publication",
        );
        assert!(
            protected_snapshot(h, &host) == before,
            "writer drain changed a protected inode, mode or content"
        );
        assert!(
            !format!("\n{}", host.events()).contains("\nsystemctl "),
            "source publication changed daemon state"
        );
        let migrator_name = Path::new(MIGRATOR_PATH)
            .file_name()
            .and_then(|n| n.to_str())
            .expect("migrator name");
        for (source, published) in [
            (self.w2.join(MIGRATOR_PATH), host.installed(migrator_name)),
            (
                self.w2.join(MIGRATOR_PATH),
                host.at(&format!("opt/current/{MIGRATOR_PATH}")),
            ),
            (
                self.w2.join("hololive/hololive-api/VERSION"),
                host.at("opt/current/hololive/hololive-api/VERSION"),
            ),
        ] {
            assert!(
                same_file(&source, &published),
                "{} was not published to {}",
                source.display(),
                published.display()
            );
        }
        assert_eq!(
            read(host.at("opt/current/.source-revision")).trim(),
            head(h, &self.w2),
            "card deployment revision was not published"
        );
        self.assert_card_backup(&host);
        self.card_host = host;
    }

    fn assert_card_backup(&self, host: &SyncHost) {
        let h = self.e.h;
        let found = backups(host, &format!("{}-", short_head(h, &self.w2)));
        let [backup] = found.as_slice() else {
            panic!("card rollback copy is missing or holds runtime data: {found:?}");
        };
        assert!(
            !exists(backup.join("runtime-config")) && !exists(backup.join("data")),
            "card rollback copy is missing or holds runtime data: {found:?}"
        );
        assert!(
            same_file(self.w1.join(MIGRATOR_PATH), backup.join(MIGRATOR_PATH)),
            "card rollback copy lost the previous migrator"
        );
    }

    fn prepare_source_only(&mut self) -> (String, String) {
        let h = self.e.h;
        let host = SyncHost(self.e.clone_tree(&self.card_host.0, "host-source"));
        self.source_repo = self.e.clone_tree(&self.w2, "repo-source");
        let installed = head(h, &self.source_repo);

        run(
            h,
            None,
            "chmod",
            [
                Path::new("-R"),
                Path::new("go-w"),
                host.at("opt/current/scripts").as_path(),
                host.at("opt/current/hololive").as_path(),
            ],
        );
        run(
            h,
            None,
            "chmod",
            [
                Path::new("go-w"),
                host.at("opt").as_path(),
                host.at("opt/current").as_path(),
                host.at("usr-local-libexec").as_path(),
            ],
        );
        overwrite(
            path("scripts/deploy/sync-opt-current.sh"),
            self.source_repo.join("scripts/deploy/sync-opt-current.sh"),
        );
        overwrite_text(
            self.source_repo.join("hololive/hololive-api/VERSION"),
            "new release\n",
        );
        append_file(self.source_repo.join("Cargo.toml"), "resolver = \"3\"\n");
        overwrite_text(self.source_repo.join("Cargo.lock"), "version = 4\n");
        append_file(self.source_repo.join(QUADLET_README), "\nUpdated runbook\n");
        commit(h, &self.source_repo, "new-release");

        self.card_host = host;
        (installed, head(h, &self.source_repo))
    }

    fn assert_source_only_rejections(&self, installed: &str, next: &str) {
        let (e, host) = (&self.e, &self.card_host);
        e.rejects(
            &host.with(&self.source_repo, &["--source-only", next]),
            "stale precursor",
            "installed revision mismatch",
        );
        let source_only = ["--source-only", installed];

        let untracked = self.source_repo.join("untracked");
        put(&untracked, "foreign\n");
        e.rejects(
            &host.with(&self.source_repo, &source_only),
            "unreviewed source",
            "clean checkout",
        );
        remove(&untracked);

        let drift = SyncHost(e.clone_tree(&host.0, "host-source-drift"));
        append_file(
            drift.at("opt/current/hololive/hololive-api/VERSION"),
            "foreign\n",
        );
        e.rejects(
            &drift.with(&self.source_repo, &source_only),
            "unreviewed precursor bytes",
            "content or path mismatch",
        );

        let deleted = e.clone_tree(&self.source_repo, "repo-source-deleted");
        remove(deleted.join("hololive/hololive-api/VERSION"));
        commit(e.h, &deleted, "remove-source");
        e.rejects(
            &host.with(&deleted, &source_only),
            "removed source",
            "regular-file modifications",
        );

        self.assert_cargo_rejections(&source_only);
        self.assert_source_only_protected_paths(&source_only);
    }

    fn assert_cargo_rejections(&self, source_only: &[&str]) {
        let (e, host) = (&self.e, &self.card_host);
        let drift = SyncHost(e.clone_tree(&host.0, "host-cargo-drift"));
        append_file(drift.at("opt/current/Cargo.lock"), "foreign\n");
        e.rejects(
            &drift.with(&self.source_repo, source_only),
            "installed lockfile drift",
            "content or path mismatch: Cargo.lock",
        );

        let executable = e.clone_tree(&self.source_repo, "repo-cargo-executable");
        chmod(executable.join("Cargo.toml"), 0o755);
        commit(e.h, &executable, "executable-manifest");
        e.rejects(
            &host.with(&executable, source_only),
            "executable workspace manifest",
            "regular-file modifications",
        );

        let sibling = e.clone_tree(&self.source_repo, "repo-source-sibling");
        append_file(sibling.join("Cargo.lock.bak"), "changed\n");
        commit(e.h, &sibling, "changed-sibling");
        e.rejects(
            &host.with(&sibling, source_only),
            "lockfile backup",
            "unapproved source-only path: Cargo.lock.bak",
        );
    }

    fn assert_source_only_protected_paths(&self, source_only: &[&str]) {
        let (e, host) = (&self.e, &self.card_host);
        let reserved = e.clone_tree(&self.source_repo, "repo-source-reserved");
        put(host.at("canary"), "retained\n");
        symlink("/canary", reserved.join(".source-revision"));
        commit(e.h, &reserved, "reserved-stamp");
        e.rejects(
            &host.with(&reserved, source_only),
            "reserved stamp",
            "reserved source-revision",
        );
        self.assert_canary();

        let protected = e.clone_tree(&self.source_repo, "repo-source-protected");
        append_file(
            protected.join("scripts/deploy/verify-exec-tree-ownership.sh"),
            "echo ran >/canary\n",
        );
        commit(e.h, &protected, "protected-change");
        e.rejects(
            &host.with(&protected, source_only),
            "changed install helper",
            "unapproved source-only path",
        );
        self.assert_canary();

        let host_change = e.clone_tree(&self.source_repo, "repo-source-unit");
        let unit = "deploy/quadlet/hololive-bot/hololive-api.container";
        append_file(host_change.join(unit), "\n");
        commit(e.h, &host_change, "unit-change");
        e.rejects(
            &host.with(&host_change, source_only),
            "changed API unit alongside Quadlet documentation",
            &format!("unapproved source-only path: {unit}"),
        );

        let lineage = e.clone_tree(&self.source_repo, "repo-source-lineage");
        append_file(
            lineage.join("hololive/hololive-api/src/migration_runner/queries/lineage_head.sql"),
            "\n",
        );
        commit(e.h, &lineage, "lineage-change");
        e.rejects(
            &host.with(&lineage, source_only),
            "changed migration runner query",
            "protected source path",
        );
    }

    fn assert_canary(&self) {
        assert_eq!(
            read(self.card_host.at("canary")),
            "retained\n",
            "a rejected source-only run changed an external file"
        );
    }

    fn assert_unsafe_coordinator_authority(&self, installed: &str) {
        for (name, attack) in COORDINATOR_ATTACKS {
            let host = SyncHost(
                self.e
                    .clone_tree(&self.card_host.0, &format!("host-source-unsafe-{name}")),
            );
            attack(
                self.e.h,
                &host,
                &host.at("opt/current/scripts/deploy/quadlet-redeploy-service.sh"),
            );
            self.e.rejects(
                &host.with(&self.source_repo, &["--source-only", installed]),
                name,
                "unsafe installed coordinator authority",
            );
        }
    }

    fn assert_partial_publication(&self, installed: &str, next: &str) {
        let (e, h) = (&self.e, self.e.h);
        let host = SyncHost(e.clone_tree(&self.card_host.0, "host-source-partial"));
        put(
            host.at("events.fail-before"),
            "/opt/current/scripts/deploy/sync-opt-current.sh\n",
        );
        let source_only = ["--source-only", installed];
        fails(
            "partial publication",
            &e.sync(&host.with(&self.source_repo, &source_only)),
        );
        assert!(
            same_file(
                self.source_repo.join("hololive/hololive-api/VERSION"),
                host.at("opt/current/hololive/hololive-api/VERSION")
            ) && same_file(
                self.w2.join("scripts/deploy/sync-opt-current.sh"),
                host.at("opt/current/scripts/deploy/sync-opt-current.sh")
            ),
            "partial publication did not stop at the injected file"
        );
        let stamp = read(host.at("opt/current/.source-revision"));
        assert_eq!(
            stamp.trim(),
            format!("incomplete {installed} -> {next}"),
            "partial publication stamp = {:?}",
            stamp.trim()
        );
        let found = backups(&host, &format!("{}-", short_head(h, &self.source_repo)));
        assert!(
            found.first().is_some_and(|backup| same_file(
                self.w2.join("hololive/hololive-api/VERSION"),
                backup.join("hololive/hololive-api/VERSION")
            )),
            "partial publication lost its recovery point"
        );
        e.rejects(
            &host.with(&self.source_repo, &source_only),
            "partial publication replay",
            "installed revision mismatch",
        );
    }

    fn protected_with_migrator(&self) -> String {
        let host = &self.card_host;
        let migrator_name = Path::new(MIGRATOR_PATH).file_name().expect("migrator name");
        let r = self.e.h.bash(
            &Cmd::new(MIGRATOR_METADATA)
                .arg(host.installed(migrator_name.to_str().expect("utf-8 name")))
                .arg(host.at(&format!("opt/current/{MIGRATOR_PATH}"))),
        );
        succeeds("migrator metadata", &r);
        protected_snapshot(self.e.h, host) + &r.stdout
    }

    fn assert_source_only_publication(&self, installed: &str, next: &str) {
        let (e, h, host) = (&self.e, self.e.h, &self.card_host);
        let before = self.protected_with_migrator();
        e.syncs(
            &host.with(&self.source_repo, &["--source-only", installed]),
            "source-only",
        );
        assert!(
            self.protected_with_migrator() == before,
            "source-only replaced protected metadata or bytes"
        );
        assert!(
            !format!("\n{}", host.events()).contains("\nsystemctl "),
            "source-only invoked systemctl"
        );
        assert_eq!(
            read(host.at("opt/current/.source-revision")).trim(),
            next,
            "source revision not published"
        );
        let found = backups(host, &format!("{}-", short_head(h, &self.source_repo)));
        let [backup] = found.as_slice() else {
            panic!("missing source recovery point: {found:?}");
        };
        assert_eq!(
            read(backup.join(".source-revision")).trim(),
            installed,
            "missing source recovery point: {found:?}"
        );
        for rel in [
            "Cargo.toml",
            "Cargo.lock",
            QUADLET_README,
            "scripts/deploy/sync-opt-current.sh",
            "hololive/hololive-api/VERSION",
        ] {
            assert!(
                same_file(
                    self.source_repo.join(rel),
                    host.at(&format!("opt/current/{rel}"))
                ) && same_file(self.w2.join(rel), backup.join(rel)),
                "{rel} was not published with a recovery copy"
            );
        }
    }

    fn assert_application_only_drift(&self) {
        let e = &self.e;
        for (i, rel) in DRIFT_PATHS.iter().enumerate() {
            let host = SyncHost(e.clone_tree(&self.w1_host.0, &format!("host-drift-{i}")));
            append_file(host.at(rel), "\n# drift\n");
            e.rejects(
                &host.with(&self.w2, APPLICATION_ONLY),
                rel,
                "application-only",
            );
        }

        let migrator_override = SyncHost(e.clone_tree(&self.w1_host.0, "host-override"));
        put(
            migrator_override.installed("hololive-db-migrate.container.d/60-command.conf"),
            "[Container]\nExec=--configure-login-roles\n",
        );
        e.rejects(
            &migrator_override.with(&self.w2, APPLICATION_ONLY),
            "migrator override",
            "requires the schema-only migrator",
        );
        e.rejects(
            &self.w1_host.with(&self.w1, APPLICATION_ONLY),
            "pool candidate",
            "requires the schema-only migrator",
        );

        let drift = e.clone_tree(&self.w2, "repo-infra-change");
        put(drift.join("deploy/postgres/unreviewed.conf"), "drift\n");
        commit(e.h, &drift, "changed-infrastructure");
        e.rejects(
            &self.w1_host.with(&drift, APPLICATION_ONLY),
            "candidate infrastructure",
            "application-only tree drift",
        );
    }
}
