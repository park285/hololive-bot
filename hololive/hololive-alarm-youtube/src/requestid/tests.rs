use super::outbox_request_id;

#[test]
fn outbox_request_ids_trim_and_keep_caller_order_like_go() {
    assert_eq!(
        outbox_request_id(" room 1 ", &["k2", " k1 "]),
        "hololive-outbox:6b14dd9d2c8eaf7d219725cb9a468204"
    );
    assert_eq!(
        outbox_request_id("room", &["only"]),
        "hololive-outbox:07a84246e93f0ad89f60c393bc44c3f3"
    );
}
