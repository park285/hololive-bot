pub(super) fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

pub(super) fn join(args: &[&str]) -> String {
    args.join(" ").trim().to_owned()
}

pub(super) fn parse_int(token: &str) -> Option<i64> {
    token.parse().ok()
}

pub(super) fn parse_positive(token: &str) -> Option<i64> {
    parse_int(token.trim()).filter(|value| *value > 0)
}
