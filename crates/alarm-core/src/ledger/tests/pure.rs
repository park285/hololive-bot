use crate::ledger::{reissued_client_request_id, releasable};

#[test]
fn only_trimmed_claim_and_transition_keys_are_released() {
    let keys = [
        "  notified:claim:room:v:0:live ",
        "notified:claim:event:room:c:0:fp:live_catchup",
        "notified:schedule:transition:room:room:v:1:2",
        "notified:schedule:transition:event:room:c:fp:1:2",
        "notified:upcoming:event:room:c:1:fp",
        "notified:schedule:index:room:c:fp",
        "notified:logical:claim:room",
        "   ",
        "other",
    ]
    .map(str::to_owned);
    assert_eq!(
        releasable(&keys),
        [
            "notified:claim:room:v:0:live",
            "notified:claim:event:room:c:0:fp:live_catchup",
            "notified:schedule:transition:room:room:v:1:2",
            "notified:schedule:transition:event:room:c:fp:1:2",
        ]
    );
}

#[test]
fn reissued_request_ids_follow_the_iris_client_rules() {
    let long = "a".repeat(158);
    let cases = [
        (" alarm-base-1 ", 1, Some("alarm-base-1:r1")),
        ("alarm-base-1", 2, Some("alarm-base-1:r2")),
        ("alarm-base-1", 0, None),
        ("alarm-base-1", 3, None),
        ("alarm-base-1:r1", 2, None),
        ("", 1, None),
        ("abc", 1, None),
        ("alarm base 1", 1, None),
        (long.as_str(), 1, None),
    ];
    for (base, generation, expected) in cases {
        assert_eq!(
            reissued_client_request_id(base, generation).as_deref(),
            expected,
            "{base:?} {generation}"
        );
    }
}
