use super::super::redact::sanitize;

#[test]
fn sanitize_matches_go_vectors() {
    for line in include_str!("../testdata/redact.jsonl").lines() {
        let [input, expected]: [String; 2] = serde_json::from_str(line).expect("vector");
        assert_eq!(sanitize(&input), expected, "input {input:?}");
    }
}
