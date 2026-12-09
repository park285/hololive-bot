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
fn lease_owners_trim_hostnames_distinguish_identities_and_reject_empty_hosts() {
    let owner = instance_id_on("youtube-dispatcher", "  host-a\n").expect("owner");
    let trimmed = instance_id_on("youtube-dispatcher", "host-a").expect("trimmed");
    let other_host = instance_id_on("youtube-dispatcher", "host-b").expect("other host");
    let other_prefix = instance_id_on("dispatcher", "host-a").expect("other prefix");
    assert_ne!(owner, "");
    assert_eq!(owner, trimmed);
    assert_ne!(owner, other_host);
    assert_ne!(owner, other_prefix);
    assert!(instance_id_on("dispatcher", " \n").is_err());
}
