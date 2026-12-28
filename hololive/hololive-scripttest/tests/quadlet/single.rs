use std::path::{Path, PathBuf};

use hololive_scripttest::{Cmd, Harness, Output, exists, fails, path, read, size, skip, succeeds};

use super::fixture::{
    API, API_CANDIDATE, DeployCase, ORIGIN_DENIED, OTHER_REVISION, PAIR_BASELINE, PAIR_CANDIDATE,
    REVISION, WORKER, WORKER_IMAGE, api_hex, append_text, copy_dir, has_quadlet, helper, put,
    quadlet_exec_start, read_line, same_file, worker_hex, zeros,
};

const VAULT_GATE: &str = "[Unit]
Wants=iris-vault-gate@hololive-db-migrate.service
After=iris-vault-gate@hololive-db-migrate.service

[Service]
ExecCondition=+/bin/sh -c '/usr/bin/systemctl start --no-ask-password iris-vault-gate@hololive-db-migrate.service || exit 255'
";

const POOL_FIVE: &str = "[Container]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n";

const UNSUPPORTED_DEPLOY_ORIGINS: &[&str] = &[
    "etc/containers/systemd/hololive-bot/container.d/60-pool.conf",
    "etc/containers/systemd/hololive-bot/hololive-.container.d/60-pool.conf",
    "etc/containers/systemd/hololive-bot/hololive-collector-.container.d/60-pool.conf",
    "etc/containers/systemd/container.d/60-pool.conf",
    "run/containers/systemd/hololive-api.container.d/60-pool.conf",
    "run/containers/systemd/users/hololive-.container.d/60-pool.conf",
    "usr/share/containers/systemd/nested/hololive-.container.d/60-pool.conf",
    "run/containers/systemd/nested/hololive-api.container",
    "etc/systemd/system/hololive-api.service.d/60-pool.conf",
    "run/systemd/system/hololive-.service.d/60-pool.conf",
    "usr/lib/systemd/system/service.d/60-pool.conf",
    "run/systemd/generator/hololive-api.service.d/60-pool.conf",
    "run/systemd/generator.early/hololive-api.service",
    "custom-systemd/hololive-api.service.d/60-pool.conf",
    "etc/systemd/system/hololive-api.service",
];

const ENDPOINT_CASES: &[(&str, &str)] = &[
    ("changed", ""),
    (
        "override",
        "HOLOLIVE_CENTRAL_POSTGRES_HOST=holo-postgres\nHOLOLIVE_CENTRAL_POSTGRES_PORT=5432\n",
    ),
    ("missing", "HOLOLIVE_CENTRAL_POSTGRES_HOST=\n"),
    ("invalid", "HOLOLIVE_CENTRAL_POSTGRES_PORT=65536\n"),
    (
        "unresolved",
        "HOLOLIVE_CENTRAL_POSTGRES_HOST=${UNKNOWN_ENDPOINT}\n",
    ),
];

const SUCCESS_ORDER: &[&str] = &[
    "pair capture hololive-api previous",
    "pair rollback hololive-api previous",
    "pair check hololive-api previous",
    "pair candidate hololive-api candidate",
    "pair check hololive-api candidate",
    "pair verify-source hololive-api candidate",
    "pair check-templates hololive-api candidate",
    "systemctl daemon-reload",
    "migrator-command",
    "systemctl start hololive-db-migrate.service",
    "journal sync",
    "journal migration 70",
    "writer-sql hololive_runtime",
    "pair activate hololive-api candidate",
    "systemctl daemon-reload",
    "systemctl restart hololive-api.service",
    "pair verify-live hololive-api candidate",
];

const FIRST_ADOPTION_ORDER: &[&str] = &[
    "pair prepare hololive-alarm-worker previous",
    "systemctl daemon-reload",
    "pair candidate hololive-alarm-worker candidate",
    "migrator-command",
    "systemctl start hololive-db-migrate.service",
    "journal sync",
    "journal migration 70",
    "pair activate hololive-alarm-worker candidate",
    "systemctl restart hololive-alarm-worker.service",
    "pair verify-live hololive-alarm-worker candidate",
];

const APPROVED_ROLLBACK_ORDER: &[&str] = &[
    "pair verify hololive-api previous",
    "pair check hololive-api previous",
    "pair activate hololive-api previous",
    "systemctl daemon-reload",
    "systemctl restart hololive-api.service",
    "pair verify-live hololive-api previous",
];

#[test]
fn deploy_migrates_with_the_candidate_before_activation() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    put(
        c.quadlet("hololive-db-migrate.container.d/50-iris-vault-gate.conf"),
        VAULT_GATE,
    );
    put(
        c.quadlet("hololive-db-migrate.container.d/80-mcs.conf"),
        "[Container]\nSecurityLabelLevel=s0:c900,c901\n",
    );
    if has_quadlet() {
        put(
            c.quadlet("hololive-db-migrate.container.d/50-migrator-image.conf"),
            format!("[Container]\nImage=sha256:{}\n", api_hex()),
        );
        let cmd = generated_migrator(&h, &c);
        put(
            c.state("generated-command"),
            cmd.strip_prefix("ExecStart=").expect("ExecStart"),
        );
    }
    succeeds("tag removed after resolution", &c.deploy("api_untagged"));
    c.assert_order("success", SUCCESS_ORDER);
    c.assert_no_call("success", r"^pair (prepare|activate hololive-api previous)");
    assert!(
        c.installed_pair(API) == PAIR_CANDIDATE && read_line(c.state("runtime")) == PAIR_CANDIDATE,
        "candidate pair is not active"
    );
    assert_eq!(
        read_line(c.state("migrated-with")),
        format!("sha256:{}", api_hex()),
        "migration did not use the candidate image"
    );
    let release = c.release();
    assert_eq!(
        read_line(release.join("nrestarts-before")),
        "3",
        "NRestarts baseline was not recorded"
    );

    c.clear_calls();
    succeeds(
        "rollback check",
        &c.rollback_release("rollback_check", &release, "--check"),
    );
    c.assert_order(
        "rollback check",
        &[
            "pair verify hololive-api previous",
            "pair check hololive-api previous",
        ],
    );
    c.assert_no_call("rollback check", r"^(pair activate |systemctl )");
}

fn generated_migrator(h: &Harness, c: &DeployCase<'_>) -> String {
    let units = h.temp_dir().join("units");
    copy_dir(
        h,
        &path("deploy/quadlet/hololive-bot"),
        &units.display().to_string(),
    );
    copy_dir(
        h,
        &c.quadlet("hololive-db-migrate.container.d"),
        &format!("{}/", units.display()),
    );
    quadlet_exec_start(h, &units, "hololive-db-migrate").expect("generated migrator command")
}

#[test]
fn migrator_rejects_late_image_override_before_start() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    put(
        c.quadlet("hololive-db-migrate.container.d/80-image.conf"),
        format!("[Container]\nImage=sha256:{}\n", worker_hex()),
    );
    let out = c.deploy("success");
    fails("late migrator override", &out);
    c.assert_output(&out, r"^\[OUTCOME\] not_activated .*stage=migration");
    if has_quadlet() {
        assert!(
            generated_migrator(&h, &c)
                .ends_with(&format!(" sha256:{} --schema-only", worker_hex()))
        );
    }
    c.assert_output(&out, "cannot confirm loaded schema-only migrator");
    c.assert_no_call(
        "late override",
        r"^(pair activate |systemctl (start|restart))",
    );
}

#[test]
fn migrator_rejects_modified_vault_gate() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    put(
        c.quadlet("hololive-db-migrate.container.d/50-iris-vault-gate.conf"),
        VAULT_GATE.replace("exit 255", "exit 0"),
    );
    let out = c.deploy("success");
    fails("modified vault gate", &out);
    c.assert_output(&out, "cannot confirm loaded schema-only migrator");
    c.assert_no_call(
        "modified vault gate",
        r"^(pair activate |systemctl (start|restart))",
    );
}

#[test]
fn migrator_rejects_unverified_loaded_command() {
    for reason in [
        "earlier_tag",
        "stale_image",
        "wrong_entrypoint",
        "bootstrap",
        "missing_command",
        "multiple_commands",
        "joined_tail",
        "joined_entrypoint",
        "ignore_errors",
    ] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        fails(reason, &c.deploy(reason));
        c.assert_order(reason, &["systemctl daemon-reload", "migrator-command"]);
        c.assert_no_call(reason, r"^(pair activate |systemctl (start|restart))");
    }
}

#[test]
fn deploy_outcome_lines() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    c.assert_output(
        &c.deploy("success"),
        r"^\[OUTCOME\] deployed service=hololive-api",
    );
}

#[test]
fn first_adoption_pins_the_running_image() {
    let h = Harness::new();
    let c = DeployCase::new(&h, WORKER, false, REVISION);
    succeeds(
        "first adoption",
        &c.run(
            "first_adoption",
            &worker_hex(),
            &[&helper(), WORKER, WORKER_IMAGE, API_CANDIDATE],
        ),
    );
    c.assert_order("first adoption", FIRST_ADOPTION_ORDER);
    c.assert_no_call("first adoption", r"^pair capture ");
    assert!(
        read_line(c.state("migrated-with")) == format!("sha256:{}", api_hex())
            && c.installed_pair(WORKER) == PAIR_CANDIDATE,
        "first adoption did not migrate with the API image and activate the candidate"
    );
}

#[test]
fn worker_replacement_requires_matching_private_and_public_templates() {
    let h = Harness::new();
    let c = DeployCase::new(&h, WORKER, true, REVISION);
    let name = "owner_mismatch";
    let outcome = c.run(
        name,
        &worker_hex(),
        &[&helper(), WORKER, WORKER_IMAGE, API_CANDIDATE],
    );
    fails(name, &outcome);
    c.assert_order(
        name,
        &[
            "pair check-templates hololive-alarm-worker candidate",
            "pair check-templates hololive-api template-owner",
        ],
    );
    c.assert_no_call(
        name,
        r"^(pair activate |systemctl (restart|stop|mask|start hololive-db-migrate))",
    );
}

#[test]
fn an_invalid_publication_prevents_migration_and_restart() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    let name = "template_check_failure";
    fails(name, &c.deploy(name));
    c.assert_order(
        name,
        &[
            "pair check hololive-api candidate",
            "pair check-templates hololive-api candidate",
        ],
    );
    c.assert_no_call(
        name,
        r"^(pair activate |systemctl (restart|stop|mask|start hololive-db-migrate))",
    );
    assert_eq!(read_line(c.state("runtime")), PAIR_BASELINE);
}

#[test]
fn existing_migration_is_never_adopted() {
    for reason in ["active_migrator", "migrating", "queued_migrator"] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        fails(reason, &c.deploy(reason));
        c.assert_no_call(reason, r"^(pair activate |systemctl (start|restart))");
    }
}

#[test]
fn migration_failure_stops_before_activation() {
    for name in [
        "migration_failure",
        "fence_during_migration",
        "migration_sync_failure",
        "skipped_migration",
        "stale_invocation",
        "mismatched_invocation",
    ] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        let r = c.deploy(name);
        fails(name, &r);
        c.assert_no_call(name, r"^(pair activate |systemctl restart )");
        assert!(
            c.installed_pair(API) == PAIR_BASELINE
                && read_line(c.state("runtime")) == PAIR_BASELINE,
            "{name}: running pair changed"
        );
        c.assert_output(
            &r,
            r"^\[OUTCOME\] not_activated service=hololive-api stage=migration",
        );
    }
}

#[test]
fn failure_after_activation_needs_an_approved_rollback() {
    for name in ["health_failure", "auto_restart"] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        let r = c.deploy(name);
        fails(name, &r);
        c.assert_order(
            name,
            &[
                "pair activate hololive-api candidate",
                "systemctl restart hololive-api.service",
            ],
        );
        c.assert_no_call(name, r"^pair activate hololive-api previous");
        assert_eq!(
            c.installed_pair(API),
            PAIR_CANDIDATE,
            "{name}: helper replaced the candidate pair by itself"
        );
        c.assert_output(
            &r,
            r"^\[OUTCOME\] failed_after_activation service=hololive-api .*compatibility is approved",
        );
        c.clear_calls();
        let label = format!("{name} rollback");
        succeeds(&label, &c.rollback_release(name, &c.release(), "--apply"));
        c.assert_order(&label, APPROVED_ROLLBACK_ORDER);
        assert!(
            c.installed_pair(API) == "previous" && read_line(c.state("runtime")) == "previous",
            "{name}: approved rollback did not restore the previous pair"
        );
    }
}

#[test]
fn rollback_restores_the_previous_base_unit() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    let unit = c.quadlet("hololive-api.container");
    put(c.state("new-unit"), read(&unit));
    put(
        c.state("previous-unit"),
        format!("# previous revision definition\n{}", read(&unit)),
    );
    fails("unit changed", &c.deploy("health_failure"));
    assert!(
        same_file(&unit, c.state("new-unit")),
        "helper changed the base unit without an approved rollback"
    );
    succeeds(
        "approved rollback",
        &c.rollback_release("health_failure", &c.release(), "--apply"),
    );
    assert!(
        same_file(&unit, c.state("previous-unit")),
        "rollback kept the new base unit definition with the previous image"
    );
    assert!(
        same_file(
            c.release().join("rollback-replaced-hololive-api.container"),
            c.state("new-unit")
        ),
        "the replaced base unit was not retained in the release"
    );
}

const SEAL_ROLLBACK: &str =
    r#"cd "$1" && sha256sum previous/pair.json previous.endpoint rollback.conf >rollback.sha256"#;

fn prior_release(h: &Harness, c: &DeployCase<'_>, unit: &str, endpoint: &str) -> PathBuf {
    let release = c.current("artifacts/worker-profile/releases/hololive-api-v2-prior");
    put(release.join("service"), "hololive-api\n");
    put(release.join("previous/profile.json"), "profile\n");
    put(
        release.join("previous/pair.json"),
        format!("{{\"image\":\"sha256:{}\"}}\n", zeros(8)),
    );
    put(
        release.join("previous/50-worker-profile.conf"),
        "pair=previous\n",
    );
    put(release.join("previous/unit.container"), unit);
    put(
        release.join("rollback.conf"),
        "pair=previous\napp_version=captured\n",
    );
    put(release.join("previous.endpoint"), format!("{endpoint}\n"));
    succeeds(
        "seal rollback evidence",
        &h.bash(&Cmd::new(SEAL_ROLLBACK).arg(&release)),
    );
    release
}

fn previous_endpoint_unit(unit: &str) -> String {
    unit.split_inclusive('\n')
        .map(|line| {
            if line.starts_with("Environment=HOLOLIVE_CENTRAL_POSTGRES_HOST=") {
                "Environment=HOLOLIVE_CENTRAL_POSTGRES_HOST=other-pooler\n"
            } else if line.starts_with("Environment=HOLOLIVE_CENTRAL_POSTGRES_PORT=") {
                "Environment=HOLOLIVE_CENTRAL_POSTGRES_PORT=6000\n"
            } else {
                line
            }
        })
        .collect()
}

#[test]
fn rollback_compares_effective_endpoints() {
    for &(name, env) in ENDPOINT_CASES {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        let previous = previous_endpoint_unit(&read(c.quadlet("hololive-api.container")));
        put(c.state("previous-unit"), &previous);
        let endpoint = if name == "override" {
            "holo-postgres|5432"
        } else {
            "other-pooler|6000"
        };
        prior_release(&h, &c, &previous, endpoint);
        append_text(c.compose(), env);
        for mode in ["--check", "--apply"] {
            assert_endpoint_rollback(&c, name, mode);
        }
    }
}

fn assert_endpoint_rollback(c: &DeployCase<'_>, name: &str, mode: &str) {
    c.clear_calls();
    let r = c.rollback_release("health_failure", &c.release(), mode);
    if name == "override" {
        succeeds(&format!("same effective endpoint rollback {mode}"), &r);
        return;
    }
    fails(&format!("unsafe endpoint rollback {name} {mode}"), &r);
    c.assert_no_call(
        "endpoint rollback rejected",
        r"^(pair activate |systemctl )",
    );
    assert!(
        exists(c.release().join("previous/unit.container")),
        "rollback recovery unit lost"
    );
}

#[test]
fn deploy_and_rollback_refuse_a_held_writer_lock() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    let held_lock = c.hold_lock();

    let r = c.deploy("success");
    fails("concurrent deploy", &r);
    c.assert_output(&r, "another central Quadlet writer is running");
    assert_eq!(
        size(c.state("calls")),
        0,
        "helper made calls while locked out"
    );

    let r = c.rollback_release(
        "success",
        &c.current("artifacts/worker-profile/releases/missing"),
        "--apply",
    );
    fails("concurrent rollback", &r);
    c.assert_output(&r, "another central Quadlet writer is running");
    assert_eq!(
        size(c.state("calls")),
        0,
        "rollback made calls while locked out"
    );
    drop(held_lock);
}

#[test]
fn failed_restoration_retains_the_release_pairs() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    fails("restore failure deploy", &c.deploy("restore_failure"));
    let release = c.release();
    fails(
        "restore failure rollback",
        &c.rollback_release("restore_failure", &release, "--apply"),
    );
    assert!(
        exists(release.join("previous/profile.json"))
            && exists(release.join("candidate/profile.json")),
        "release pairs were not retained"
    );
}

#[test]
fn preflight_rejects_before_any_change() {
    let h = Harness::new();
    let single = DeployCase::new(&h, API, true, REVISION);
    fails(
        "single writer before card",
        &single.deploy("single_before_card"),
    );
    single.assert_no_call(
        "single_before_card",
        r"^(pair |systemctl (stop|start|restart|daemon-reload))",
    );

    let mismatch = DeployCase::new(&h, WORKER, true, OTHER_REVISION);
    let mismatch_result = mismatch.run(
        "revision_mismatch",
        &worker_hex(),
        &[&helper(), WORKER, WORKER_IMAGE, API_CANDIDATE],
    );
    fails("revision mismatch", &mismatch_result);

    let capacity = DeployCase::new(&h, API, true, REVISION);
    append_text(capacity.compose(), "BOT_POSTGRES_POOL_MAX_CONNS=40\n");
    let capacity_result = capacity.deploy("capacity");
    fails("capacity", &capacity_result);

    for (c, r) in [(&mismatch, &mismatch_result), (&capacity, &capacity_result)] {
        assert_preflight_rejection(c, r);
    }
}

fn assert_preflight_rejection(c: &DeployCase<'_>, r: &Output) {
    c.assert_no_call(
        "preflight",
        r"^(pair |systemctl (daemon-reload|start|restart))",
    );
    assert!(
        !exists(c.current("artifacts")),
        "preflight created release storage"
    );
    c.assert_output(r, r"^\[OUTCOME\] not_activated .* stage=preflight");
}

fn assert_untouched(c: &DeployCase<'_>, label: &str) {
    assert!(
        !exists(c.state("migrated-with")) && !exists(c.current("artifacts")),
        "{label}: rejection changed deployment state"
    );
}

fn origin_section(origin: &str) -> &'static str {
    if origin.contains("/systemd/system/")
        || origin.contains("/systemd/generator")
        || origin.starts_with("custom-systemd/")
    {
        "Service"
    } else {
        "Container"
    }
}

#[test]
fn deploy_rejects_unsupported_override_origins() {
    for origin in UNSUPPORTED_DEPLOY_ORIGINS {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        put(
            c.at(origin),
            format!(
                "[{}]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
                origin_section(origin)
            ),
        );
        let r = c.deploy("success");
        fails(origin, &r);
        c.assert_output(&r, ORIGIN_DENIED);
        c.assert_no_call(
            origin,
            r"^(pair |systemctl (daemon-reload|start|restart|stop|mask|unmask))",
        );
        assert_eq!(
            c.installed_pair(API),
            PAIR_BASELINE,
            "{origin}: origin rejection changed the installed pair"
        );
        assert_untouched(&c, origin);
    }

    for state in ["manager-environment", "manager-reload-required"] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        put(c.state(state), "QUADLET_UNIT_DIRS=/unreviewed\n");
        let r = c.deploy("success");
        fails(state, &r);
        c.assert_output(&r, ORIGIN_DENIED);
        c.assert_no_call(
            state,
            r"^(pair |systemctl (daemon-reload|start|restart|stop|mask|unmask))",
        );
        assert_untouched(&c, state);
    }
}

#[test]
fn deploy_rejects_execution_overrides() {
    for directive in [
        "PodmanArgs=--env ADMIN_API_POSTGRES_POOL_MAX_CONNS=5",
        "GlobalArgs=--module=/unreviewed.conf",
        "EnvironmentHost=true",
    ] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        put(
            c.quadlet("hololive-api.container.d/60-pool.conf"),
            format!("[Container]\n{directive}\n"),
        );
        let r = c.deploy("success");
        fails(directive, &r);
        c.assert_output(&r, "unsupported Quadlet execution override:");
        c.assert_no_call(
            directive,
            r"^(pair |systemctl (daemon-reload|start|restart|stop))",
        );
    }
}

#[test]
fn deploy_keeps_neutral_mcs_policies() {
    for level in ["s0:c900,c901", "s0:c902,c903"] {
        let h = Harness::new();
        let c = DeployCase::new(&h, API, true, REVISION);
        let policy = c.at("etc/containers/systemd/hololive-api.container.d/70-security.conf");
        let body = format!("[Container]\nSecurityLabelLevel={level}\n");
        put(&policy, &body);
        succeeds(&format!("neutral MCS {level}"), &c.deploy("success"));
        assert!(
            read(&policy) == body && c.installed_pair(API) == PAIR_CANDIDATE,
            "{level}: deployment rewrote the MCS policy or did not activate"
        );
    }

    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    put(
        c.at("etc/containers/systemd/hololive-api.container.d/70-security.conf"),
        "[Container]\nSecurityLabelLevel=s0:c900,c901\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
    );
    let r = c.deploy("success");
    fails("mixed security and capacity", &r);
    c.assert_output(&r, ORIGIN_DENIED);
    c.assert_no_call(
        "mixed",
        r"^(pair |systemctl (daemon-reload|start|restart|stop))",
    );
    assert_untouched(&c, "mixed security and capacity");
}

#[test]
fn quadlet_applies_inherited_overrides() {
    if !has_quadlet() {
        skip("podman quadlet generator is not installed");
        return;
    }
    let h = Harness::new();
    let units = h.temp_dir().join("units");
    copy_dir(
        &h,
        &path("deploy/quadlet/hololive-bot"),
        &units.display().to_string(),
    );
    let drop_in = units.join("hololive-.container.d/60-pool.conf");
    put(&drop_in, POOL_FIVE);
    let exec_start = quadlet_exec_start(&h, &units, API);
    assert!(
        exec_start
            .as_deref()
            .is_some_and(|line| line.contains("ADMIN_API_POSTGRES_POOL_MAX_CONNS=5")),
        "actual Quadlet did not apply the inherited capacity override: {exec_start:?}"
    );

    put(&drop_in, "[Container]\nSecurityLabelLevel=s0:c900,c901\n");
    let exec_start = quadlet_exec_start(&h, &units, API);
    assert!(
        exec_start.as_deref().is_some_and(|line| {
            line.contains("label=level:s0:c900,c901")
                && !line.contains("ADMIN_API_POSTGRES_POOL_MAX_CONNS=5")
        }),
        "actual Quadlet did not retain only the neutral MCS setting: {exec_start:?}"
    );
}

#[test]
fn rollback_validates_retained_unit_caps() {
    let h = Harness::new();
    let live = DeployCase::new(&h, API, true, REVISION);
    append_text(live.compose(), "ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n");
    succeeds(
        "increased capacity within the budget",
        &live.deploy("success"),
    );
    assert_eq!(
        live.installed_pair(API),
        PAIR_CANDIDATE,
        "matching capacity did not activate"
    );

    for name in [
        "unit_default",
        "compose_override",
        "dropin_override",
        "exhausted",
    ] {
        retained_unit_cap_case(name);
    }
}

fn retained_unit_cap_case(name: &str) {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    let unit = c.quadlet("hololive-api.container");
    put(
        c.state("previous-unit"),
        format!(
            "{}\n[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=5\n",
            read(&unit)
        ),
    );
    succeeds(&format!("{name} fixture deployment"), &c.deploy("success"));
    let release = c.release();
    match name {
        "compose_override" => append_text(c.compose(), "ADMIN_API_POSTGRES_POOL_MAX_CONNS=4\n"),
        "dropin_override" => put(
            format!("{}.d/60-pool.conf", unit.display()),
            "[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=4\n",
        ),
        "exhausted" => append_text(c.compose(), "BOT_POSTGRES_POOL_MAX_CONNS=40\n"),
        _ => {}
    }
    for mode in ["--check", "--apply"] {
        assert_retained_cap_rollback(&c, name, &release, mode);
    }
}

fn assert_retained_cap_rollback(c: &DeployCase<'_>, name: &str, release: &Path, mode: &str) {
    c.clear_calls();
    let r = c.rollback_release("success", release, mode);
    if name != "exhausted" {
        succeeds(&format!("{name} rollback {mode}"), &r);
        return;
    }
    fails(&format!("exhausted rollback {mode}"), &r);
    c.assert_no_call("capacity", r"^(pair activate |systemctl )");
    assert!(
        !same_file(
            c.quadlet("hololive-api.container"),
            release.join("previous/unit.container")
        ),
        "unsafe rollback replaced the base unit"
    );
    assert!(
        c.installed_pair(API) == PAIR_CANDIDATE && exists(release.join("previous/profile.json")),
        "capacity rejection lost the current pair or its recovery"
    );
}

#[test]
fn rollback_requires_current_contracts_and_sealed_evidence() {
    let h = Harness::new();
    let c = DeployCase::new(&h, API, true, REVISION);
    let unit = read(c.quadlet("hololive-api.container"));
    let release = prior_release(&h, &c, &unit, "holo-postgres|5432");
    for mode in ["--check", "--apply"] {
        succeeds(
            &format!("retained release {mode}"),
            &c.rollback_release("success", &release, mode),
        );
    }

    let evidence = release.join("previous.endpoint");
    let captured = read(&evidence);
    put(&evidence, "other-pooler|6000\n");
    fails(
        "changed rollback evidence",
        &c.rollback_release("success", &release, "--check"),
    );
    put(&evidence, captured);

    let image = c.state(&format!("images/sha256_{}", zeros(8)));
    for (contract, labels) in [
        ("absent", ""),
        ("incompatible", "schema=other\ntemplate=minijinja-v1\n"),
        ("go-template", "schema=text-file-v1\n"),
        (
            "inline-media",
            "schema=text-file-v1\ntemplate=minijinja-v1\n",
        ),
    ] {
        let kept: String = read(&image)
            .split_inclusive('\n')
            .filter(|line| {
                !line.starts_with("schema=")
                    && !line.starts_with("template=")
                    && !line.starts_with("media=")
            })
            .collect();
        put(&image, kept + labels);
        for mode in ["--check", "--apply"] {
            c.clear_calls();
            fails(
                &format!("{contract} outbox schema {mode}"),
                &c.rollback_release("success", &release, mode),
            );
            c.assert_no_call(
                contract,
                r"^(pair activate |systemctl (restart|start|daemon-reload))",
            );
        }
    }
}
