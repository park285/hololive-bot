use hololive_shared::rfc3339::Timestamp;

#[cfg(test)]
mod tests;

pub fn parse_published_at(value: &str) -> Option<Timestamp> {
    let value = value.trim();
    value
        .parse::<Timestamp>()
        .ok()
        .or_else(|| Timestamp::parse_compact_zone(value))
        .map(Timestamp::utc)
}
