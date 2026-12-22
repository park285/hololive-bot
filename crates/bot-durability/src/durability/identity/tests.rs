use super::{Invalid, client_request_id};

#[test]
fn a_client_request_id_is_trimmed_and_checked_for_emptiness_before_format() {
    for value in ["", "   "] {
        assert_eq!(
            client_request_id(value),
            Err(Invalid::Empty("client request id"))
        );
    }
    for value in ["a".repeat(7), "a".repeat(161), "a b c d e".to_owned()] {
        assert_eq!(client_request_id(&value), Err(Invalid::ClientRequestId));
    }
    for value in ["a".repeat(8), "a".repeat(160)] {
        assert_eq!(client_request_id(&format!(" {value} ")), Ok(&*value));
    }
}
