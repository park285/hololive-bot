use super::*;

pub(super) const TEST_USER_HZ: NonZeroU64 = NonZeroU64::new(100).expect("non-zero");

impl Snapshot {
    pub(in super::super) fn parse(sources: &Sources<'_>) -> Self {
        Self::parse_with_hz(sources, Some(TEST_USER_HZ))
    }
}
