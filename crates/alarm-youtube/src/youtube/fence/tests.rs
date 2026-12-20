use super::{Observation, Reason, check};

fn matched(id: i64) -> Observation {
    Observation {
        id,
        status: "SENDING".to_owned(),
        status_matches: true,
        owner_matches: true,
        version_matches: true,
        lease_valid: true,
        membership_matches: true,
        members_non_terminal: true,
        request_matches: true,
        applied: false,
    }
}

type Mutation = fn(&mut Observation);

fn priority_cases() -> [(Mutation, Reason); 8] {
    [
        (
            |o| {
                o.status_matches = false;
                o.owner_matches = false;
                o.request_matches = false;
            },
            Reason::StatusChanged,
        ),
        (
            |o| {
                o.owner_matches = false;
                o.version_matches = false;
            },
            Reason::OwnerChanged,
        ),
        (
            |o| {
                o.version_matches = false;
                o.lease_valid = false;
            },
            Reason::VersionChanged,
        ),
        (
            |o| {
                o.lease_valid = false;
                o.members_non_terminal = false;
            },
            Reason::LeaseExpired,
        ),
        (
            |o| {
                o.members_non_terminal = false;
                o.membership_matches = false;
            },
            Reason::MemberTerminal,
        ),
        (
            |o| {
                o.membership_matches = false;
                o.request_matches = false;
            },
            Reason::MembershipChanged,
        ),
        (|o| o.request_matches = false, Reason::RequestChanged),
        (|_| {}, Reason::PeerMissed),
    ]
}

#[test]
fn the_first_failed_condition_names_the_miss() {
    for (mutate, reason) in priority_cases() {
        let mut observation = matched(7);
        mutate(&mut observation);
        let miss = check("begin", &[7], &[observation]).expect_err("miss");
        assert_eq!(miss.rows.len(), 1);
        assert_eq!(miss.rows[0].reason, reason);
        assert_eq!(miss.rows[0].status, "SENDING");
    }
}

#[test]
fn partial_application_reports_misses_in_request_order() {
    let mut applied = matched(2);
    applied.applied = true;
    let mut stale = matched(3);
    stale.status = "QUARANTINED".to_owned();
    stale.owner_matches = false;
    let miss = check("route_failures", &[3, 2, 1], &[applied.clone(), stale]).expect_err("miss");
    assert_eq!((miss.expected, miss.applied), (3, 1));
    assert_eq!(miss.unapplied_ids(), [3, 1]);
    assert!(miss.has(Reason::OwnerChanged) && miss.has(Reason::Missing));
    assert!(!miss.only_missing());
    assert_eq!(
        miss.to_string(),
        "route_failures: send fence miss: applied 1 of 3: 3=owner_changed(QUARANTINED), 1=missing"
    );
    assert_eq!(check("mark_sent", &[2], &[applied, matched(9)]), Ok(()));
}

#[test]
fn ownership_is_held_only_while_the_row_fence_matches() {
    let held = [
        Reason::MemberTerminal,
        Reason::MembershipChanged,
        Reason::RequestChanged,
        Reason::PeerMissed,
    ];
    let lost = [
        Reason::Missing,
        Reason::StatusChanged,
        Reason::OwnerChanged,
        Reason::VersionChanged,
        Reason::LeaseExpired,
    ];
    assert!(held.iter().all(|reason| reason.ownership_held()));
    assert!(lost.iter().all(|reason| !reason.ownership_held()));
}
