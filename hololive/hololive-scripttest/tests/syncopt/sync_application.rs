use std::fs::{File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hololive_scripttest::{Cmd, Harness, fails, path, read, remove, succeeds, symlink};

use super::sync_fixture::{
    SyncEnv, SyncHost, append_file, backups, chmod, commit, glob_prefix, head, overwrite,
    overwrite_text, podman_chown, put, run, same_file, short_head,
};
use super::sync_guards::{RUNTIME_PATHS, unreviewed_runtime_repo, user_write_acl};

const QUADLET_README: &str = "deploy/quadlet/README.md";

const PROTECTED_SNAPSHOT: &str = r#"cd "$1"
find etc-containers-systemd usr-local-libexec etc-systemd-system etc-nftables.d etc-stack-secrets run/hololive-bot \
  opt/current/{deploy/{postgres,nginx,topology,quadlet/hololive-bot},hololive/hololive-api/scripts/init-db,data,logs,backups,runtime-config,artifacts/worker-profile} \
  -type f -printf '%p %i %m %U:%G %T@ %C@\n' -exec sha256sum {} + | LC_ALL=C sort"#;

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

struct SourceWindow<'h> {
    e: SyncEnv<'h>,
    installed_repo: PathBuf,
    source_repo: PathBuf,
    host: SyncHost,
}

impl<'h> SourceWindow<'h> {
    fn new(h: &'h Harness) -> Self {
        let e = SyncEnv::new(h);
        let installed_repo = unreviewed_runtime_repo(&e, "repo");
        put(
            installed_repo.join("hololive/hololive-api/VERSION"),
            "installed release\n",
        );
        put(installed_repo.join("Cargo.toml"), "[workspace]\n");
        put(installed_repo.join("Cargo.lock"), "version = 3\n");
        put(installed_repo.join("Cargo.lock.bak"), "retained\n");
        commit(h, &installed_repo, "installed-release");

        let host = e.host("host-source", "1");
        e.syncs(&host.with(&installed_repo, &[]), "installation");
        stamp_accepted_host(&host);
        restrict_group_writes(h, &host);

        let source_repo = e.clone_tree(&installed_repo, "repo-source");
        overwrite(
            path("scripts/deploy/sync-opt-current.sh"),
            source_repo.join("scripts/deploy/sync-opt-current.sh"),
        );
        overwrite_text(
            source_repo.join("hololive/hololive-api/VERSION"),
            "new release\n",
        );
        append_file(source_repo.join("Cargo.toml"), "resolver = \"3\"\n");
        overwrite_text(source_repo.join("Cargo.lock"), "version = 4\n");
        append_file(source_repo.join(QUADLET_README), "\nUpdated runbook\n");
        commit(h, &source_repo, "new-release");

        Self {
            e,
            installed_repo,
            source_repo,
            host,
        }
    }
}

fn restrict_group_writes(h: &Harness, host: &SyncHost) {
    for rel in ["opt/current/scripts", "opt/current/hololive"] {
        run(
            h,
            None,
            "chmod",
            [Path::new("-R"), Path::new("go-w"), host.at(rel).as_path()],
        );
    }
    for rel in ["opt", "opt/current", "usr-local-libexec"] {
        run(
            h,
            None,
            "chmod",
            [Path::new("go-w"), host.at(rel).as_path()],
        );
    }
}

fn stamp_accepted_host(host: &SyncHost) {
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
fn source_only_publishes_reviewed_changes_and_refuses_everything_else() {
    let h = Harness::new();
    let p = SourceWindow::new(&h);
    let installed = head(&h, &p.installed_repo);
    let next = head(&h, &p.source_repo);
    p.assert_source_only_rejections(&installed, &next);
    p.assert_installed_drift(&installed);
    p.assert_unsafe_coordinator_authority(&installed);
    p.assert_partial_publication(&installed, &next);
    p.assert_source_only_publication(&installed, &next);
}

impl SourceWindow<'_> {
    fn assert_source_only_rejections(&self, installed: &str, next: &str) {
        let (e, host) = (&self.e, &self.host);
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
        let (e, host) = (&self.e, &self.host);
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
        let (e, host) = (&self.e, &self.host);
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
            read(self.host.at("canary")),
            "retained\n",
            "a rejected source-only run changed an external file"
        );
    }

    fn assert_unsafe_coordinator_authority(&self, installed: &str) {
        for (name, attack) in COORDINATOR_ATTACKS {
            let host = SyncHost(
                self.e
                    .clone_tree(&self.host.0, &format!("host-source-unsafe-{name}")),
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
        let host = SyncHost(e.clone_tree(&self.host.0, "host-source-partial"));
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
                self.installed_repo
                    .join("scripts/deploy/sync-opt-current.sh"),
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
                self.installed_repo.join("hololive/hololive-api/VERSION"),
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

    fn assert_source_only_publication(&self, installed: &str, next: &str) {
        let (e, h, host) = (&self.e, self.e.h, &self.host);
        let before = protected_snapshot(h, host);
        e.syncs(
            &host.with(&self.source_repo, &["--source-only", installed]),
            "source-only",
        );
        assert!(
            protected_snapshot(h, host) == before,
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
                ) && same_file(self.installed_repo.join(rel), backup.join(rel)),
                "{rel} was not published with a recovery copy"
            );
        }
    }

    fn assert_installed_drift(&self, installed: &str) {
        let e = &self.e;
        let source_only = ["--source-only", installed];
        for (i, rel) in DRIFT_PATHS.iter().enumerate() {
            let host = SyncHost(e.clone_tree(&self.host.0, &format!("host-drift-{i}")));
            append_file(host.at(rel), "\n# drift\n");
            e.rejects(&host.with(&self.source_repo, &source_only), rel, " drift: ");
        }

        let migrator_override = SyncHost(e.clone_tree(&self.host.0, "host-override"));
        put(
            migrator_override.installed("hololive-db-migrate.container.d/60-command.conf"),
            "[Container]\nExec=--configure-login-roles\n",
        );
        e.rejects(
            &migrator_override.with(&self.source_repo, &source_only),
            "migrator override",
            "requires the schema-only migrator",
        );
    }
}
