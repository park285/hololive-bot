use std::path::{Path, PathBuf};

use hololive_scripttest::{Harness, exists, fails, read, remove, succeeds, symlink};

use super::fixture::{
    API, DeployCase, EPOCH_NEW, NO, OTHER_REVISION, PAIR_BASELINE, PAIR_CANDIDATE, WORKER, YES,
    api_hex, append_text, command, has_line, put, read_line, zeros,
};

const HELD_RESUME_CALLS: &str =
    r"^(writer-sql |pair activate |systemctl (daemon-reload|unmask|start|restart))";

const QUIESCE_ORDER: &[&str] = &[
    "guard arm hololive-alarm-worker.service",
    "guard arm hololive-api.service",
    "guard check hololive-alarm-worker.service",
    "guard check hololive-api.service",
    "pair verify-captured hololive-alarm-worker previous",
    "guard check hololive-alarm-worker.service",
    "systemctl stop hololive-alarm-worker.service",
    "journal stop hololive-alarm-worker.service",
    "exit-status hololive-alarm-worker.service",
    "pair verify-captured hololive-api previous",
    "guard check hololive-api.service",
    "systemctl stop hololive-api.service",
    "journal stop hololive-api.service",
    "exit-status hololive-api.service",
    "guard seal hololive-alarm-worker.service",
    "guard seal hololive-api.service",
];

const RESUME_ORDER: &[&str] = &[
    "systemctl daemon-reload",
    "migrator-command",
    "writers-gate",
    "drain session opened",
    "systemctl start hololive-db-migrate.service",
    "drain session closed",
    "journal sync",
    "journal migration 70",
    "writer-sql hololive_alarm_worker",
    "writer-sql hololive_runtime",
    "pair activate hololive-alarm-worker candidate",
    "pair activate hololive-api candidate",
    "systemctl unmask hololive-alarm-worker.service",
    "systemctl start hololive-alarm-worker.service",
    "journal start hololive-alarm-worker.service 71",
    "pair verify-live hololive-alarm-worker candidate",
    "systemctl unmask hololive-api.service",
    "systemctl start hololive-api.service",
    "journal start hololive-api.service 72",
    "pair verify-live hololive-api candidate",
];

const OTHER_POOLER: &str =
    "HOLOLIVE_CENTRAL_POSTGRES_HOST=other-pooler\nHOLOLIVE_CENTRAL_POSTGRES_PORT=6000\n";

#[test]
fn coordinated_resume_starts_only_the_complete_candidate_pair() {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    c.assert_order("quiesce", QUIESCE_ORDER);

    c.clear_calls();
    append_text(c.compose(), "BOT_POSTGRES_POOL_MAX_CONNS=40\n");
    fails(
        "exhausted held resume",
        &c.resume("success", &api_release, &worker_release),
    );
    c.assert_held_pair();
    c.assert_no_call(
        "capacity",
        r"^(pair activate |systemctl (unmask|start|restart|daemon-reload))",
    );
    assert!(
        exists(api_release.join("previous/profile.json"))
            && exists(worker_release.join("previous/profile.json")),
        "capacity rejection discarded retained recovery pairs"
    );

    put(c.compose(), "VALKEY_BIND_IP=100.100.1.8\n");
    c.server_epoch = EPOCH_NEW.to_owned();
    succeeds(
        "coordinated resume",
        &c.resume(
            "success",
            &c.coordinated_release(API),
            &c.coordinated_release(WORKER),
        ),
    );
    c.assert_candidate_pair_running();
    c.assert_order("resume", RESUME_ORDER);
    succeeds(
        "completed opening allows a single deploy",
        &c.deploy("success"),
    );
}

#[test]
fn quiesce_refuses_unsafe_originals() {
    let h = Harness::new();
    let pooled = DeployCase::coordinated(&h);
    put(
        pooled.state("running-endpoint"),
        "POSTGRES_HOST=other-pooler\nPOSTGRES_PORT=6000\n",
    );
    append_text(pooled.compose(), OTHER_POOLER);
    pooled.clear_calls();
    fails("pooled original", &pooled.quiesce_with("success"));
    pooled.assert_no_call("pooled-candidate", r"^(guard arm |systemctl stop )");

    let capped = DeployCase::coordinated(&h);
    put(
        capped.quadlet("hololive-api.container.d/60-pool.conf"),
        "[Service]\nEnvironment=ADMIN_API_POSTGRES_POOL_MAX_CONNS=40\n",
    );
    capped.clear_calls();
    fails("installed pool cap", &capped.quiesce_with("success"));
    capped.assert_no_call("installed-cap", r"^(guard arm |systemctl stop )");
}

#[test]
fn held_pair_survives_reboot_until_resume() {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();

    c.server_epoch = EPOCH_NEW.to_owned();
    simulate_reboot(&c);
    assert!(
        !exists(c.state("unsafe-start")),
        "reboot started a retained old writer against the new Iris"
    );
    succeeds(
        "resume after reboot",
        &c.resume("success", &api_release, &worker_release),
    );
    c.assert_candidate_pair_running();
}

pub fn simulate_reboot(c: &DeployCase<'_>) {
    let systemctl = c.fakebin.join("systemctl").display().to_string();
    succeeds(
        "simulate reboot",
        &c.run("success", &api_hex(), &[&systemctl, "simulate-reboot"]),
    );
    c.assert_held_pair();
}

#[test]
fn partial_publication_stays_held_until_verified_resume() {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();

    c.server_epoch = EPOCH_NEW.to_owned();
    fails(
        "partial activation",
        &c.resume("api_activation_failure", &api_release, &worker_release),
    );
    c.assert_held_pair();
    assert!(
        c.installed_pair(WORKER) == PAIR_CANDIDATE && c.installed_pair(API) == PAIR_BASELINE,
        "partial activation did not preserve the actual installed pair state"
    );
    succeeds(
        "explicit resume",
        &c.resume("success", &api_release, &worker_release),
    );
    c.assert_candidate_pair_running();
    assert_eq!(
        c.count_calls("systemctl start hololive-db-migrate.service"),
        1,
        "resuming a partial publication repeated the migration"
    );
}

#[test]
fn stale_source_or_incomplete_hold_cannot_resume() {
    let h = Harness::new();
    let mut stale = DeployCase::coordinated(&h);
    let (api_release, worker_release) = stale.quiesce();
    put(
        stale.current(".source-revision"),
        format!("{OTHER_REVISION}\n"),
    );
    stale.server_epoch = EPOCH_NEW.to_owned();
    fails(
        "stale prepared source",
        &stale.resume("success", &api_release, &worker_release),
    );
    stale.assert_held_pair();
    assert!(
        !exists(stale.state("migrated-with")),
        "stale preparation reached migration"
    );

    let mut lost = DeployCase::coordinated(&h);
    let (api_release, worker_release) = lost.quiesce();
    put(lost.state("hololive-api/active"), "true\n");
    lost.server_epoch = EPOCH_NEW.to_owned();
    fails(
        "running peer",
        &lost.resume("success", &api_release, &worker_release),
    );
    assert!(
        read_line(lost.state("hololive-api/active")) == YES
            && read_line(lost.state("hololive-alarm-worker/active")) == NO
            && read_line(lost.state("hololive-alarm-worker/loadstate")) == "masked"
            && !exists(lost.state("migrated-with")),
        "incomplete hold triggered migration or changed the other peer"
    );
}

#[test]
fn single_writer_work_cannot_bypass_a_partial_guard() {
    let h = Harness::new();
    let c = DeployCase::coordinated(&h);
    fails("partial guard", &c.quiesce_with("partial_guard"));
    assert!(
        exists(c.state("hololive-alarm-worker/guard"))
            && !exists(c.state("hololive-api/guard"))
            && read_line(c.state("hololive-api/active")) == YES,
        "only the peer should hold a start guard"
    );

    let api_release = c.coordinated_release(API);
    c.clear_calls();
    fails("single deploy", &c.deploy("success"));
    fails(
        "single rollback",
        &c.rollback_release("success", &api_release, "--apply"),
    );
    c.assert_no_call("partial_guard", r"^(pair |writer-sql |podman |systemctl )");
}

fn incomplete_stop_never_issues_a_receipt(reason: &str) {
    let h = Harness::new();
    let c = DeployCase::coordinated(&h);
    fails(reason, &c.quiesce_with(reason));
    assert!(
        !exists(c.coordinated_release(API).join("quiesced")),
        "{reason}: a stop receipt was issued"
    );
    assert_incomplete_stop(&c, reason);
    c.assert_no_call(
        reason,
        r"^(pair activate |systemctl (start|restart|unmask))",
    );
    c.clear_calls();
    fails(
        &format!("{reason} resume"),
        &c.resume(
            "success",
            &c.coordinated_release(API),
            &c.coordinated_release(WORKER),
        ),
    );
    c.assert_no_call(
        reason,
        r"^(writer-sql |podman exec |pair activate |systemctl (start|stop|restart|unmask))",
    );
}

mod incomplete_stops_never_issue_a_receipt {
    crate::fixture::case_tests!(super::incomplete_stop_never_issues_a_receipt:
        generation_changed,
        invocation_changed,
        other_stopped_invocation,
        residual_pid,
        residual_container,
        inventory_failure,
        failed_stop,
        stop_command_failed,
        abnormal_success_result,
        lost_guard,
        missing_job,
        other_done_job,
        journal_failure,
        gc_exit_143,
        missing_exit,
        peer_changed,
    );
}

fn assert_incomplete_stop(c: &DeployCase<'_>, reason: &str) {
    match reason {
        "lost_guard" | "invocation_changed" => c.assert_no_call(reason, r"^systemctl stop "),
        "peer_changed" => c.assert_no_call(reason, r"^systemctl stop hololive-api.service$"),
        "gc_exit_143" => {
            let stop = c.coordinated_release(WORKER).join("stop");
            assert!(
                has_line(&stop.join("terminal"), "ExecMainCode=0")
                    && has_line(&stop.join("container-exit"), "143"),
                "a collected manager default hid the original container exit 143"
            );
        }
        "failed_stop" | "abnormal_success_result" => assert_abnormal_stop_evidence(c),
        _ => {}
    }
}

fn assert_abnormal_stop_evidence(c: &DeployCase<'_>) {
    assert!(
        has_line(
            &c.coordinated_release(WORKER).join("stop/terminal"),
            "ExecMainStatus=143"
        ),
        "abnormal original exit evidence was lost"
    );
    assert!(
        exists(c.state("hololive-alarm-worker/guard")) && exists(c.state("hololive-api/guard")),
        "an abnormal stop released the start guards"
    );
}

fn unsafe_resume_keeps_the_pair_held(reason: &str) {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    let worker_release = tamper_resume(&c, reason, &api_release, worker_release);
    c.clear_calls();
    fails(reason, &c.resume("success", &api_release, &worker_release));
    c.assert_held_pair();
    c.assert_no_call(reason, HELD_RESUME_CALLS);
}

mod unsafe_resumes_keep_the_pair_held {
    crate::fixture::case_tests!(super::unsafe_resume_keeps_the_pair_held:
        foreign_mask,
        wrong_owner,
        replaced_owner,
        mixed_release,
        swapped_generation,
        legacy_receipt,
        other_pooler,
        tls,
    );
}

fn tamper_resume(
    c: &DeployCase<'_>,
    reason: &str,
    api_release: &Path,
    worker_release: PathBuf,
) -> PathBuf {
    let marker = api_release
        .parent()
        .expect("release parent")
        .join(".central-writer-hold");
    match reason {
        "wrong_owner" => {
            remove(&marker);
            symlink(worker_release.file_name().expect("release name"), &marker);
        }
        "replaced_owner" => {
            remove(&marker);
            put(&marker, read(api_release.join("captured.invocation")));
        }
        "foreign_mask" => {
            let mask = c.at("etc/systemd/system/hololive-api.service");
            remove(&mask);
            symlink("/dev/null", &mask);
        }
        "mixed_release" => return mix_release(c, &worker_release),
        "swapped_generation" => put(
            worker_release.join("previous/pair.json"),
            format!("{{\"container_id\":\"{}\"}}\n", zeros(2)),
        ),
        "legacy_receipt" => legacy_receipt(api_release),
        "other_pooler" => append_text(c.compose(), OTHER_POOLER),
        "tls" => append_text(c.compose(), "POSTGRES_SSLMODE=require\n"),
        _ => {}
    }
    worker_release
}

fn mix_release(c: &DeployCase<'_>, worker_release: &Path) -> PathBuf {
    let copied = PathBuf::from(format!("{}-other", worker_release.display()));
    command(
        c.h,
        "cp",
        [Path::new("-a"), worker_release, copied.as_path()],
    );
    let copied_name = copied
        .file_name()
        .and_then(|n| n.to_str())
        .expect("copied release name");
    command(
        c.h,
        "ln",
        [
            Path::new("-PT"),
            Path::new("--"),
            c.at("etc/systemd/system/hololive-alarm-worker.service")
                .as_path(),
            c.at(&format!("etc/systemd/system/.{copied_name}.mask"))
                .as_path(),
        ],
    );
    copied
}

fn legacy_receipt(api_release: &Path) {
    let receipt = api_release.join("quiesced");
    let rest: String = read(&receipt).split_inclusive('\n').skip(1).collect();
    put(&receipt, format!("false\nguarded-stop-v1\n{rest}"));
}

#[test]
fn failed_gate_or_migration_keeps_the_pair_held() {
    for reason in [
        "gate_failure",
        "sql_failure_hololive_runtime",
        "sql_failure_hololive_alarm_worker",
        "migration_failure",
        "migration_sync_failure",
        "skipped_migration",
        "stale_invocation",
    ] {
        failed_gate_or_migration_case(reason);
    }

    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    fails(
        "PostgreSQL restart during the final API start",
        &c.resume("last_pg_restart", &api_release, &worker_release),
    );
    c.assert_held_pair();
    assert!(
        exists(
            api_release
                .parent()
                .expect("release parent")
                .join(".central-writer-hold")
        ),
        "the hold was released before the final infrastructure check"
    );
}

#[test]
fn resume_rejects_stale_migrator_before_writers_gate_and_receipt() {
    for reason in ["stale_image", "joined_tail", "migrating", "queued_migrator"] {
        reject_existing_migrator(reason);
    }
}

fn reject_existing_migrator(reason: &str) {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    c.server_epoch = EPOCH_NEW.to_owned();
    c.clear_calls();
    let out = c.resume(reason, &api_release, &worker_release);
    fails(reason, &out);
    c.assert_output(&out, r"^\[OUTCOME\] quiescence_failed .*stage=migration");
    c.assert_order("resume", &["systemctl daemon-reload", "migrator-command"]);
    c.assert_no_call(
        "resume",
        r"^(writers-gate|pair activate |systemctl (start|unmask))",
    );
    assert!(!exists(api_release.join("migration")));
    c.assert_held_pair();
}

fn failed_gate_or_migration_case(reason: &str) {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    fails(reason, &c.resume(reason, &api_release, &worker_release));
    c.assert_no_call(reason, r"^(pair activate |systemctl (unmask|restart))");
    if reason == "migration_sync_failure" {
        assert!(!exists(api_release.join("migration/completed")));
        c.assert_order(reason, &["writers-gate", "journal sync"]);
        c.assert_no_call(reason, r"^journal migration ");
    }
    if matches!(reason, "skipped_migration" | "stale_invocation") {
        assert!(!exists(api_release.join("migration/completed")));
        c.assert_order(reason, &["writers-gate", "journal migration 70"]);
    }
    if reason == "gate_failure" {
        c.assert_no_call(reason, r"^systemctl start hololive-db-migrate");
    }
    c.assert_held_pair();
    c.clear_calls();
    fails(
        &format!("{reason} retry"),
        &c.resume(reason, &api_release, &worker_release),
    );
    c.assert_no_call(
        reason,
        r"^(pair activate |systemctl (start|restart|unmask))",
    );
}

#[test]
fn rejected_candidate_starts_stay_held() {
    for writer in [API, WORKER] {
        let h = Harness::new();
        let mut c = DeployCase::coordinated(&h);
        let (api_release, worker_release) = c.quiesce();
        c.clear_calls();
        let r = c.resume(
            &format!("verify_failure_{writer}"),
            &api_release,
            &worker_release,
        );
        fails(writer, &r);
        if writer == WORKER {
            c.assert_no_call(
                writer,
                r"^systemctl (unmask|start|restart|stop) hololive-api.service$",
            );
            c.assert_no_call(writer, r"^guard (arm|check|seal) hololive-api.service$");
        }
        c.assert_held_pair();
        assert!(
            !exists(c.state("unguarded-stop")),
            "{writer}: recovery stopped a writer without a start guard"
        );
        assert!(
            !format!("\n{}", r.combined()).contains("\n[OUTCOME] deployed"),
            "{writer}: a failed pair was recorded as deployed"
        );
        simulate_reboot(&c);
    }
}
