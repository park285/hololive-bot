use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use hololive_scripttest::{
    Cmd, Harness, exists, fails, mode, path, read, remove, succeeds, symlink,
};

use super::sync_fixture::{
    SyncEnv, SyncHost, append_file, backups, chmod, glob_prefix, head, mkdirs, overwrite,
    podman_chown, put, remove_all, rename, same_file,
};

const DEFAULT_VALKEY_IMAGE: &str = "docker.io/valkey/valkey:9.2.2-alpine3.25";
const PINNED_VALKEY_IMAGE: &str = "localhost/iris-stack-valkey:pinned";
const STALE_START: &str =
    "installed Valkey start checks differ from the checkout; run a full sync first";
pub const UNSUPPORTED_ORIGIN: &str = "unsupported Quadlet/systemd override origin";
const MCS_LEVEL: &str = "[Container]\nSecurityLabelLevel=s0:c900,c901\n";
const VALKEY_ONLY: &[&str] = &["--valkey-only"];
const LOCAL_DROPIN: &str = "expected an existing Valkey unit without local drop-ins";
const VAULT_GATE: &str = "[Unit]\nWants=iris-vault-gate@valkey-cache.service\nAfter=iris-vault-gate@valkey-cache.service\n\n[Service]\nExecCondition=+/bin/sh -c '/usr/bin/systemctl start --no-ask-password iris-vault-gate@valkey-cache.service || exit 255'\n";

const INSTALLED_LIBS: &[&str] = &[
    "admin-bind.sh",
    "public-bind-mounts.sh",
    "postgres-capacity.sh",
    "nginx-image.sh",
    "compose-env.sh",
    "postgres-endpoint.sh",
    "quadlet-environment.py",
    "collector-slots.sh",
    "collector-slots.tsv",
];

struct StaleStartCheck {
    label: &'static str,
    installed: &'static str,
    source: &'static str,
}

const STALE_START_CHECKS: &[StaleStartCheck] = &[
    StaleStartCheck {
        label: "stale Valkey prestart",
        installed: "usr-local-libexec/hololive-bot/quadlet-prestart",
        source: "scripts/deploy/quadlet-prestart.sh",
    },
    StaleStartCheck {
        label: "stale Valkey bind check",
        installed: "usr-local-libexec/hololive-bot/lib/admin-bind.sh",
        source: "scripts/deploy/lib/admin-bind.sh",
    },
    StaleStartCheck {
        label: "stale Quadlet environment check",
        installed: "usr-local-libexec/hololive-bot/lib/quadlet-environment.py",
        source: "scripts/deploy/lib/quadlet-environment.py",
    },
    StaleStartCheck {
        label: "stale Valkey topology",
        installed: "opt/current/deploy/topology/hosts.conf",
        source: "deploy/topology/hosts.conf",
    },
];

const VERIFIED_START_CHECKS: &[&str] = &[
    "/usr/local/libexec/hololive-bot/quadlet-prestart",
    "/usr/local/libexec/hololive-bot/lib/collector-slots.tsv",
    "/opt/hololive-bot/compose/current/deploy/topology/hosts.conf",
    "/opt/iris-stack/valkey-ha/stage.py",
];

const ALIAS_TARGETS: &[&str] = &[
    "/etc/systemd/system/held/valkey-cache.service",
    "held/valkey-cache.service",
    "/etc/systemd/system/multi-user.target.wants/valkey-cache.service",
    "../system/held/../valkey-cache.service",
    "held/valkey-cache.service/",
    "/etc/systemd/system/held/valkey-cache.service/.",
    "held/valkey-cache.service//",
];

#[test]
fn sync_opt_rejects_an_unadmitted_valkey_stage() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    let host = e.host("host", "1");
    put(host.at("events.stage-denied"), "");
    e.rejects(
        &host.with(&repo, &[]),
        "Valkey admission",
        "Valkey standalone stage is not admitted",
    );
}

#[test]
fn sync_opt_full_and_valkey_only_publication() {
    let h = Harness::new();
    let e = SyncEnv::new(&h);
    let repo = e.repo("repo");
    let host = e.host("host", "1");

    e.syncs(&host.with(&repo, &[]), "valid units");
    assert_full_install(&e, &host, &repo);
    assert_valkey_only_leaves_others(&e, &host, &repo);
    assert_valkey_bind_and_start_checks(&e, &host, &repo);
    assert_valkey_images(&e, &host, &repo);
    assert_valkey_start_check_ownership(&e, &host, &repo);
    assert_valkey_overrides(&e, &host, &repo);
}

fn assert_full_install(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    assert_units_installed(host);
    assert_installed_drop_ins_and_helpers(host, repo);
    assert_installed_libraries(e.h, host);
    assert_installed_tree(e.h, host, repo);
}

fn assert_units_installed(host: &SyncHost) {
    let mut units: Vec<_> = fs::read_dir(path("deploy/quadlet/hololive-bot"))
        .expect("read unit dir")
        .map(|entry| entry.expect("unit entry").file_name())
        .collect();
    units.sort();
    for unit in units {
        let name = unit.to_str().expect("utf-8 unit name");
        assert!(
            same_file(
                path(&format!("deploy/quadlet/hololive-bot/{name}")),
                host.installed(name)
            ),
            "staged unit not installed: {name}"
        );
    }
    assert!(
        !exists(host.installed("stale.container")),
        "unit removed from the repository stayed installed"
    );
    assert!(
        read(host.installed("hololive-api.container.d/50-worker-profile.conf"))
            .contains("io.hololive.test.worker-profile=1"),
        "worker-profile drop-in was not preserved"
    );
}

fn assert_installed_drop_ins_and_helpers(host: &SyncHost, repo: &Path) {
    for unit in ["hololive-api", "hololive-alarm-worker"] {
        let drop_in = format!("{unit}.container.d/40-x-spaces.conf");
        assert!(
            same_file(
                path(&format!("deploy/quadlet/optional/x-spaces/{drop_in}")),
                host.installed(&drop_in)
            ),
            "x-spaces drop-in not installed for {unit}"
        );
    }
    assert!(
        mode(host.at("usr-local-libexec/hololive-bot/quadlet-prestart")) & 0o111 != 0,
        "prestart helper not installed"
    );
    for lib in INSTALLED_LIBS {
        assert!(
            same_file(
                repo.join("scripts/deploy/lib").join(lib),
                host.at(&format!("usr-local-libexec/hololive-bot/lib/{lib}"))
            ),
            "prestart dependency not installed: {lib}"
        );
    }
}

fn assert_installed_tree(h: &Harness, host: &SyncHost, repo: &Path) {
    assert!(
        exists(host.at("etc-systemd-system/admin-dashboard-ingress-firewall.service")),
        "firewall unit not installed"
    );
    assert!(
        !exists(host.at("opt/current/marker"))
            && exists(host.at("opt/current/deploy/postgres/pg_hba.conf")),
        "current tree was not replaced by the staged tree"
    );
    assert!(
        host.has_event("systemctl daemon-reload"),
        "daemon-reload did not run after installation"
    );
    let got = read(host.at("opt/current/.source-revision"));
    let want = head(h, repo);
    assert!(
        got == want || got == format!("{want}\n"),
        "deploy tree records {got:?}, want the archived revision"
    );
    assert!(
        format!("\n{}", host.events()).contains("\nverify "),
        "exec-tree ownership verification did not run"
    );
    assert!(
        glob_prefix(&host.at("opt"), ".quadlet-check.").is_empty(),
        "Quadlet check directory was left behind"
    );
}

fn assert_installed_libraries(h: &Harness, host: &SyncHost) {
    let lib = format!(
        "{}/",
        host.at("usr-local-libexec/hololive-bot/lib").display()
    );
    let installed_api = host
        .installed("hololive-api.container")
        .display()
        .to_string();
    let compose = host.compose().display().to_string();
    let policy = host
        .at("opt/current/scripts/ci/postgres-capacity-policy.tsv")
        .display()
        .to_string();
    let checks = [
        (
            "endpoint",
            r#". "$1"; . "$2"; postgres_endpoint_quadlet "$3" "$4" >/dev/null"#,
            vec![
                format!("{lib}compose-env.sh"),
                format!("{lib}postgres-endpoint.sh"),
                installed_api,
                compose.clone(),
            ],
        ),
        (
            "capacity",
            r#". "$1"; postgres_capacity_assert_policy_target "$2" "$3" >/dev/null"#,
            vec![
                format!("{lib}postgres-capacity.sh"),
                policy,
                compose.clone(),
            ],
        ),
        (
            "validator",
            r#". "$1"; compose_env_validate_file_format "$2""#,
            vec![format!("{lib}compose-env.sh"), compose],
        ),
    ];
    for (label, script, args) in checks {
        succeeds(
            &format!("installed {label} library"),
            &h.bash(&Cmd::new(script).args(args)),
        );
    }

    assert_installed_validator_rejects_whitespace(h, &lib);
}

fn assert_installed_validator_rejects_whitespace(h: &Harness, lib: &str) {
    let invalid = h.temp_dir().join("invalid.env");
    put(&invalid, "KEY=value \n");
    fails(
        "installed validator accepts surrounding whitespace",
        &h.bash(
            &Cmd::new(r#". "$1"; compose_env_validate_file_format "$2""#)
                .arg(format!("{lib}compose-env.sh"))
                .arg(&invalid),
        ),
    );
}

pub fn inode_and_mtime(paths: &[&Path]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            let info =
                fs::metadata(path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
            format!("{}:{}:{}", path.display(), info.ino(), info.mtime())
        })
        .collect()
}

fn backup_inodes(host: &SyncHost) -> Vec<String> {
    let found = backups(host, "");
    inode_and_mtime(&found.iter().map(AsRef::as_ref).collect::<Vec<_>>())
}

fn assert_valkey_only_leaves_others(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let protected = [
        host.installed("hololive-api.container"),
        host.installed("holo-postgres.container"),
        host.at("opt/current/.source-revision"),
    ];
    let protected: Vec<&Path> = protected.iter().map(AsRef::as_ref).collect();
    let preserved = inode_and_mtime(&protected);
    let recovery = backup_inodes(host);

    append_file(host.installed("valkey-cache.container"), "\n");
    e.syncs(&host.with(repo, VALKEY_ONLY), "Valkey-only publication");
    assert!(
        same_file(
            host.installed("valkey-cache.container"),
            repo.join("deploy/quadlet/hololive-bot/valkey-cache.container")
        ),
        "Valkey candidate was not published"
    );
    assert!(
        inode_and_mtime(&protected) == preserved && backup_inodes(host) == recovery,
        "Valkey-only publication changed other resources"
    );
}

fn assert_valkey_bind_and_start_checks(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    append_file(host.installed("valkey-cache.container"), "\n");
    host.set_compose("VALKEY_BIND_IP", "0.0.0.0");
    e.rejects(
        &valkey_only,
        "Valkey wildcard bind",
        "VALKEY_BIND_IP must select the central Valkey endpoint",
    );
    host.set_compose("VALKEY_BIND_IP", "100.100.1.8");

    for check in STALE_START_CHECKS {
        append_file(host.at(check.installed), "\n");
        e.rejects(&valkey_only, check.label, STALE_START);
        overwrite(repo.join(check.source), host.at(check.installed));
    }
}

fn assert_valkey_images(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    let missing = host.at("events.image-missing");
    put(&missing, format!("{DEFAULT_VALKEY_IMAGE}\n"));
    e.rejects(
        &valkey_only,
        "missing Valkey image",
        &format!("Valkey image is not present: {DEFAULT_VALKEY_IMAGE}"),
    );
    host.set_compose("VALKEY_IMAGE", PINNED_VALKEY_IMAGE);
    put(&missing, format!("{PINNED_VALKEY_IMAGE}\n"));
    e.rejects(
        &valkey_only,
        "missing pinned Valkey image",
        &format!("Valkey image is not present: {PINNED_VALKEY_IMAGE}"),
    );
    host.set_compose("VALKEY_IMAGE", "-");
    remove(&missing);

    assert_empty_valkey_images_rejected(e, host, repo);

    host.set_compose("VALKEY_IMAGE", PINNED_VALKEY_IMAGE);
    put(&missing, format!("{DEFAULT_VALKEY_IMAGE}\n"));
    e.syncs(&valkey_only, "pinned Valkey image");
    assert!(
        same_file(
            host.installed("valkey-cache.container"),
            repo.join("deploy/quadlet/hololive-bot/valkey-cache.container")
        ),
        "pinned-image Valkey candidate was not published"
    );
    host.set_compose("VALKEY_IMAGE", "-");
    remove(&missing);

    for check in VERIFIED_START_CHECKS {
        assert!(
            host.has_event(&format!("verify-path {check}")),
            "Valkey start check ownership was not verified: {check}"
        );
    }
}

fn assert_empty_valkey_images_rejected(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    append_file(host.installed("valkey-cache.container"), "\n");
    host.set_compose("VALKEY_IMAGE", "");
    e.rejects(&valkey_only, "empty Valkey image", "VALKEY_IMAGE is empty");
    host.set_compose("VALKEY_IMAGE", "\"\"");
    e.rejects(
        &valkey_only,
        "empty quoted Valkey image",
        "VALKEY_IMAGE is empty",
    );
}

fn assert_valkey_start_check_ownership(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    append_file(host.installed("valkey-cache.container"), "\n");

    let check = host.at("usr-local-libexec/hololive-bot/lib/collector-slots.tsv");
    let real = host.at("usr-local-libexec/hololive-bot/lib/collector-slots.tsv.real");
    append_file(&check, "\n");
    e.rejects(&valkey_only, "stale Valkey slot table", STALE_START);
    overwrite(repo.join("scripts/deploy/lib/collector-slots.tsv"), &check);
    chmod(&check, 0o664);
    e.rejects(&valkey_only, "Valkey start check mode", STALE_START);
    chmod(&check, 0o644);
    rename(&check, &real);
    symlink("collector-slots.tsv.real", &check);
    e.rejects(&valkey_only, "symlinked Valkey start check", STALE_START);
    remove(&check);
    rename(&real, &check);
    podman_chown(e.h, "1", &check);
    e.rejects(&valkey_only, "non-root Valkey start check", STALE_START);
    podman_chown(e.h, "0", &check);

    assert_unsafe_start_check_paths(e, host, repo);
}

fn assert_unsafe_start_check_paths(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    let denied = host.at("events.ownership-denied");
    put(
        &denied,
        "/usr/local/libexec/hololive-bot/lib/collector-slots.tsv\n",
    );
    e.rejects(
        &valkey_only,
        "unsafe Valkey start check path",
        "installed Valkey start checks are writable by a non-root user",
    );
    put(&denied, "/opt/iris-stack/valkey-ha/stage.py\n");
    e.rejects(
        &valkey_only,
        "unsafe Valkey stage tool path",
        "Valkey stage tool is missing or writable by a non-root user",
    );
    e.rejects(
        &host.with(repo, &[]),
        "unsafe Valkey stage tool path in a full sync",
        "Valkey stage tool is missing or writable by a non-root user",
    );
    remove(&denied);
    let opt = host.at("opt");
    e.rejects(
        &host.with(repo, VALKEY_ONLY).opt_root(&opt),
        "other Valkey runtime tree",
        "Valkey-only publication checks the runtime tree that the prestart reads",
    );
}

fn assert_valkey_overrides(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    put(
        host.installed("valkey-cache.container.d/50-mcs-level.conf"),
        MCS_LEVEL,
    );
    e.rejects(&valkey_only, "local Valkey drop-in", LOCAL_DROPIN);
    remove_all(host.installed("valkey-cache.container.d"));
    assert_valkey_vault_gate(e, host, repo);

    put(
        host.at("etc-systemd-system/valkey-cache.service.d/override.conf"),
        "[Service]\nExecStartPre=\n",
    );
    e.rejects(&valkey_only, "Valkey service drop-in", UNSUPPORTED_ORIGIN);
    remove_all(host.at("etc-systemd-system/valkey-cache.service.d"));

    for flag in ["alias-dropin", "alias", "not-found"] {
        put(host.at(&format!("events.{flag}")), "");
        e.rejects(&valkey_only, &format!("Valkey {flag}"), UNSUPPORTED_ORIGIN);
        remove(host.at(&format!("events.{flag}")));
    }

    assert_valkey_masks(e, host, repo);
    assert_valkey_neighbours(e, host, repo);
}

fn assert_valkey_vault_gate(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    let unit = host.installed("valkey-cache.container");
    let dropins = host.installed("valkey-cache.container.d");
    let gate = dropins.join("50-iris-vault-gate.conf");

    put(&gate, VAULT_GATE);
    chmod(&gate, 0o644);
    append_file(&unit, "\n");
    e.syncs(&valkey_only, "Vault gate drop-in");
    assert!(
        same_file(
            &unit,
            repo.join("deploy/quadlet/hololive-bot/valkey-cache.container")
        ) && read(&gate) == VAULT_GATE,
        "Valkey unit beside the Vault gate was not published as-is"
    );

    append_file(&unit, "\n");
    put(&gate, VAULT_GATE.replace("|| exit 255", "|| true"));
    e.rejects(&valkey_only, "altered Vault gate drop-in", LOCAL_DROPIN);
    put(&gate, VAULT_GATE);
    chmod(&gate, 0o664);
    e.rejects(&valkey_only, "writable Vault gate drop-in", LOCAL_DROPIN);
    chmod(&gate, 0o644);

    put(
        dropins.join("60-start.conf"),
        "[Service]\nExecStartPre=/bin/true\n",
    );
    e.rejects(&valkey_only, "drop-in beside the Vault gate", LOCAL_DROPIN);
    remove(dropins.join("60-start.conf"));

    let real = e.tmp.join("vault-gate/50-iris-vault-gate.conf");
    put(&real, VAULT_GATE);
    chmod(&real, 0o644);
    remove(&gate);
    symlink(&real, &gate);
    e.rejects(&valkey_only, "symlinked Vault gate drop-in", LOCAL_DROPIN);
    remove_all(&dropins);
    symlink(e.tmp.join("vault-gate"), &dropins);
    e.rejects(&valkey_only, "symlinked Vault gate directory", LOCAL_DROPIN);
    remove(&dropins);
}

fn assert_valkey_neighbours(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    append_file(host.installed("valkey-cache.container"), "\n");
    let linked = e.tmp.join("linked-unit/valkey-cache.service");
    put(&linked, "[Service]\nExecStart=/bin/true\n");
    symlink(&linked, host.at("etc-systemd-system/staging-cache.service"));
    e.syncs(&valkey_only, "separate linked unit outside the search path");
    remove(host.at("etc-systemd-system/staging-cache.service"));

    append_file(host.installed("valkey-cache.container"), "\n");
    put(
        host.at("etc-containers-systemd/container.d/60-image.conf"),
        "[Container]\nImage=localhost/other:tag\n",
    );
    e.rejects(
        &valkey_only,
        "inherited Quadlet drop-in",
        UNSUPPORTED_ORIGIN,
    );
    remove_all(host.at("etc-containers-systemd/container.d"));
    put(
        host.at("etc-containers-systemd/valkey-cache.container.d/50-mcs-level.conf"),
        MCS_LEVEL,
    );
    e.syncs(&valkey_only, "host MCS drop-in");
    remove_all(host.at("etc-containers-systemd/valkey-cache.container.d"));
}

fn assert_valkey_masks(e: &SyncEnv<'_>, host: &SyncHost, repo: &Path) {
    let valkey_only = host.with(repo, VALKEY_ONLY);
    let unit = host.at("etc-systemd-system/valkey-cache.service");
    let alias = host.at("etc-systemd-system/valkey-alias.service");

    symlink("/dev/null", &unit);
    symlink("/run/systemd/generator/valkey-cache.service", &alias);
    e.rejects(
        &valkey_only,
        "masked Valkey unit with an alias",
        UNSUPPORTED_ORIGIN,
    );
    remove(&alias);

    for target in ALIAS_TARGETS {
        symlink(target, &alias);
        e.rejects(
            &valkey_only,
            &format!("masked Valkey unit with an alias to {target}"),
            UNSUPPORTED_ORIGIN,
        );
        remove(&alias);
    }

    let runtime_mask = host.at("run/systemd/system/valkey-cache.service");
    mkdirs(&[runtime_mask.parent().expect("runtime mask parent")]);
    symlink("/dev/null", &runtime_mask);
    e.rejects(
        &valkey_only,
        "Valkey runtime mask under the persistent mask",
        UNSUPPORTED_ORIGIN,
    );
    remove(&runtime_mask);

    remove(&unit);
    symlink("/run/systemd/generator/valkey-cache.service", &unit);
    e.rejects(
        &valkey_only,
        "Valkey mask not pointing to /dev/null",
        UNSUPPORTED_ORIGIN,
    );
    remove(&unit);
    symlink("/dev/null", &unit);
    e.syncs(&valkey_only, "persistently masked Valkey unit");
    remove(&unit);
}
