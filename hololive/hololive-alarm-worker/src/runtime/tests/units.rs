use crate::runtime::infra::instance_id_on;
use crate::runtime::scheduler_enabled;

#[test]
fn only_an_empty_or_worker_role_runs_the_scheduler() {
    for (role, want) in [
        ("", true),
        ("   ", true),
        (" Worker ", true),
        ("WORKER", true),
        ("off", false),
        ("bot", false),
        ("mystery", false),
        ("workers", false),
    ] {
        assert_eq!(scheduler_enabled(role), want, "{role:?}");
    }
}

#[test]
fn lease_owners_follow_the_go_prefix_host_pid_format() {
    let owner = instance_id_on("youtube-dispatcher", "  host-a\n").expect("owner");
    assert_eq!(
        owner,
        format!("youtube-dispatcher:host-a:{}", std::process::id())
    );
    let empty = instance_id_on("dispatcher", " \n").expect_err("empty host");
    assert_eq!(empty.to_string(), "instance id: hostname is empty");
}
