use std::path::PathBuf;

use hololive_scripttest::{Harness, exists, fails, read, succeeds};

use super::fixture::{
    API, DeployCase, INTERRUPTED_CLIENT, NO, REVISION, YES, glob_prefix, has_line, is_dir, put,
    read_line,
};

#[test]
fn opening_rejects_incomplete_states() {
    for reason in [
        "lost_hold_during_migration",
        "term_after_unmask",
        "worker_cid_changed",
    ] {
        let h = Harness::new();
        let mut c = DeployCase::coordinated(&h);
        let (api_release, worker_release) = c.quiesce();
        c.clear_calls();
        fails(reason, &c.resume(reason, &api_release, &worker_release));
        c.assert_no_call(
            reason,
            r"^systemctl (start|restart|unmask) hololive-api.service$",
        );
        let opening = is_dir(&api_release.join("opening"));
        let worker_guarded = exists(c.state("hololive-alarm-worker/guard"));
        match reason {
            "lost_hold_during_migration" => {
                c.assert_no_call(reason, r"^(writer-sql |pair activate |systemctl unmask )");
            }
            "worker_cid_changed" => {
                assert!(
                    opening
                        && worker_guarded
                        && read_line(c.state("hololive-alarm-worker/active")) == YES,
                    "a different generation was adopted or the start guard is missing"
                );
                c.assert_no_call(reason, r"^systemctl stop ");
            }
            _ => {
                assert!(
                    opening && worker_guarded,
                    "a signal right after unmask left no durable start guard"
                );
                c.assert_no_call(
                    reason,
                    r"^systemctl (stop|start|restart) hololive-(alarm-worker|api)\.service$",
                );
            }
        }
    }
}

struct OpeningState<'a> {
    reason: &'a str,
    status: i32,
    api_release: PathBuf,
    worker_release: PathBuf,
    opening: bool,
    receipt_kept: bool,
    worker_guarded: bool,
    worker_active: String,
}

fn opening_failure_keeps_the_original_receipt(reason: &str) {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    let receipt = read(api_release.join("quiesced"));
    c.clear_calls();

    let r = c.resume(reason, &api_release, &worker_release);
    assert!(r.exit_code != 0, "{reason}: a failed resume was accepted");
    c.assert_no_call(
        reason,
        r"^systemctl (start|restart|stop) hololive-api.service$",
    );
    c.assert_no_call(reason, r"^systemctl restart ");
    assert_eq!(
        c.count_calls("systemctl start hololive-db-migrate.service"),
        1,
        "{reason}: migration count differs"
    );
    assert!(
        reason == "term_before_first_unmask"
            || c.count_calls("systemctl start hololive-alarm-worker.service") == 1,
        "{reason}: the original worker start request was not issued exactly once"
    );

    let state = OpeningState {
        reason,
        status: r.exit_code,
        opening: is_dir(&api_release.join("opening")),
        receipt_kept: read(api_release.join("quiesced")) == receipt,
        worker_guarded: exists(c.state("hololive-alarm-worker/guard")),
        worker_active: read_line(c.state("hololive-alarm-worker/active")),
        api_release,
        worker_release,
    };
    opening_check(reason)(&c, &state);
}

type OpeningCheck = fn(&DeployCase<'_>, &OpeningState<'_>);

fn opening_check(reason: &str) -> OpeningCheck {
    match reason {
        "term_before_first_unmask" => assert_cancel_before_unmask,
        "term_after_first_restart" => assert_cancel_after_restart,
        "client_failed_done" | "client_failed_pending" => assert_failed_client_reheld,
        "replaced_at_launch"
        | INTERRUPTED_CLIENT
        | "client_failed_no_anchor"
        | "client_failed_foreign_cid"
        | "wrong_start_record" => assert_unverified_generation_kept,
        "rehold_evidence_unwritable" => assert_rehold_without_evidence,
        "unmask_reload_failed" => assert_unmask_undone,
        "unmask_with_residual_cid" => assert_residual_cid_held,
        _ => panic!("no opening check for {reason}"),
    }
}

mod opening_failures_keep_the_original_receipt {
    crate::fixture::case_tests!(super::opening_failure_keeps_the_original_receipt:
        term_before_first_unmask,
        term_after_first_restart,
        replaced_at_launch,
        restart_client_interrupted,
        client_failed_done,
        client_failed_pending,
        client_failed_no_anchor,
        client_failed_foreign_cid,
        wrong_start_record,
        rehold_evidence_unwritable,
        unmask_reload_failed,
        unmask_with_residual_cid,
    );
}

fn assert_cancel_before_unmask(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    assert!(
        s.status == 143 && !s.opening && s.receipt_kept,
        "canceling before the first opening lost the original receipt"
    );
    c.assert_no_call(s.reason, r"^systemctl (stop|restart|unmask) ");
    c.assert_held_pair();
}

fn assert_cancel_after_restart(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    assert!(
        s.status == 143 && !s.opening,
        "a cancellation right after the start was missed: status={} opening={}",
        s.status,
        s.opening
    );
    c.assert_order(
        s.reason,
        &[
            "systemctl start hololive-alarm-worker.service",
            "guard check hololive-alarm-worker.service",
            "systemctl stop hololive-alarm-worker.service",
            "guard seal hololive-alarm-worker.service",
        ],
    );
    c.assert_no_call(s.reason, r"^systemctl unmask hololive-api.service$");
    c.assert_held_pair();
    succeeds(
        "explicit resume after a verified re-stop",
        &c.resume("success", &s.api_release, &s.worker_release),
    );
    assert_eq!(
        c.count_calls("systemctl start hololive-db-migrate.service"),
        1,
        "the migration ran again after a re-stop"
    );
}

fn assert_failed_client_reheld(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    c.assert_order(
        s.reason,
        &[
            "systemctl start hololive-alarm-worker.service",
            "guard arm hololive-alarm-worker.service",
            "journal start hololive-alarm-worker.service 71",
            "guard check hololive-alarm-worker.service",
            "systemctl stop hololive-alarm-worker.service",
            "guard seal hololive-alarm-worker.service",
        ],
    );
    c.assert_held_pair();
    assert!(
        s.reason != "client_failed_pending" || exists(c.state("hololive-alarm-worker/poll")),
        "the pending original job was not observed after the guard"
    );
    assert!(
        s.opening && s.receipt_kept,
        "{}: a failed request published completion",
        s.reason
    );
    c.assert_no_call(
        s.reason,
        r"^(pair verify-live |systemctl unmask hololive-api.service)",
    );
}

fn assert_unverified_generation_kept(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    assert!(
        s.reason != INTERRUPTED_CLIENT || s.status == 143,
        "the interrupted client signal was missed"
    );
    assert!(
        s.opening && s.worker_guarded && s.worker_active == YES,
        "{}: an unverified generation was adopted",
        s.reason
    );
    c.assert_no_call(s.reason, r"^systemctl (stop |unmask hololive-api.service)");
}

fn assert_rehold_without_evidence(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    assert!(
        s.opening && s.worker_guarded && s.worker_active == NO,
        "an evidence write failure skipped the verified writer stop"
    );
    c.assert_no_call(
        s.reason,
        r"^(guard seal |systemctl unmask hololive-api.service)",
    );
}

fn assert_unmask_undone(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    c.assert_order(
        s.reason,
        &[
            "systemctl unmask hololive-api.service",
            "guard undo-unmask hololive-api.service",
            "systemctl stop hololive-alarm-worker.service",
        ],
    );
    assert!(
        !s.opening,
        "an incomplete opening remained after restoring the owned mask"
    );
    c.assert_held_pair();
}

fn assert_residual_cid_held(c: &DeployCase<'_>, s: &OpeningState<'_>) {
    c.assert_no_call(s.reason, r"^guard undo-unmask hololive-api.service$");
    assert!(
        s.opening && exists(c.state("hololive-api/guard")) && s.worker_active == NO,
        "a residual original CID was ignored or the peer stop was skipped"
    );
}

#[test]
fn abnormal_rehold_never_consumes_the_receipt() {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    c.clear_calls();
    fails(
        "abnormal rehold",
        &c.resume("failed_rehold", &api_release, &worker_release),
    );
    c.assert_no_call(
        "rehold",
        r"^((guard (arm|check|seal)|systemctl (stop|start|restart|unmask)) hololive-api.service)$",
    );

    let terminals: Vec<PathBuf> = glob_prefix(&worker_release, "rehold.")
        .into_iter()
        .map(|dir| dir.join("terminal"))
        .filter(|terminal| exists(terminal))
        .collect();
    assert!(
        terminals
            .first()
            .is_some_and(|terminal| has_line(terminal, "ExecMainStatus=143")),
        "the original evidence at re-stop was lost: {terminals:?}"
    );
    assert!(
        is_dir(&api_release.join("opening")) && exists(c.state("hololive-alarm-worker/guard")),
        "an incomplete re-stop was accepted"
    );

    c.clear_calls();
    fails(
        "resume after a failed re-stop",
        &c.resume("success", &api_release, &worker_release),
    );
    c.assert_no_call(
        "rehold",
        r"^(writer-sql |podman exec |pair activate |systemctl (start|restart|unmask))",
    );
}

#[test]
fn card_window_refuses_infrastructure_drift() {
    let h = Harness::new();
    let mut c = DeployCase::coordinated(&h);
    let (api_release, worker_release) = c.quiesce();
    put(c.state("pg-started"), "1794960722000000000\n");
    c.clear_calls();
    fails(
        "PostgreSQL restart with the same image",
        &c.resume("success", &api_release, &worker_release),
    );
    c.assert_no_call(
        "pg",
        r"^(writer-sql |pair activate |systemctl (unmask|start|restart))",
    );
    c.assert_held_pair();

    put(c.state("pg-started"), "1794960062300000000\n");
    c.clear_calls();
    fails(
        "remaining business-role connections",
        &c.resume("idle_frontend", &api_release, &worker_release),
    );
    c.assert_no_call(
        "frontend",
        r"^(systemctl (start hololive-db-migrate|unmask|restart)|pair activate )",
    );
    c.assert_held_pair();

    assert_single_endpoint_change_refused(&h);
}

fn assert_single_endpoint_change_refused(h: &Harness) {
    let single = DeployCase::new(h, API, false, REVISION);
    put(
        single.state("running-endpoint"),
        "POSTGRES_HOST=other-pooler\nPOSTGRES_PORT=6000\n",
    );
    let r = single.deploy("success");
    fails("single endpoint change", &r);
    single.assert_output(&r, "single-writer endpoint change refused");
    single.assert_no_call(
        "single",
        r"^(pair |systemctl (start|restart|daemon-reload))",
    );
    assert!(
        !exists(single.current("artifacts")),
        "a refused single endpoint change created a release"
    );
}
