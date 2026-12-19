#[cfg(test)]
mod tests;

use hololive_shared::rfc3339::Timestamp;

use super::coverage::{ChannelListCoverageV1, ShortsListCoverageV1, VideoListFiltersV1};
use super::lists::VideoListItemV1;
use super::model::ObservationKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageRelation {
    Disjoint,
    Equal,
    Covers,
    CoveredBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbsenceCapability {
    PositiveOnly,
    Scoped,
}

impl AbsenceCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PositiveOnly => "POSITIVE_ONLY",
            Self::Scoped => "SCOPED_ABSENCE",
        }
    }
}

impl CoverageRelation {
    pub const fn allows_absence(self) -> bool {
        matches!(self, Self::Equal | Self::Covers)
    }
}

impl ObservationKind {
    pub const fn absence_capability(self) -> AbsenceCapability {
        match self {
            Self::VideoList | Self::ShortsList | Self::LiveSnapshot => AbsenceCapability::Scoped,
            Self::CommunityPage
            | Self::ChannelProfile
            | Self::ChannelPhoto
            | Self::Schedule
            | Self::ChannelLiveCheck
            | Self::VideoLiveCheck => AbsenceCapability::PositiveOnly,
        }
    }
}

#[derive(Clone, Copy)]
struct TimeRange {
    start: Option<Timestamp>,
    end: Option<Timestamp>,
}

impl TimeRange {
    const fn of(filters: &VideoListFiltersV1) -> Self {
        Self {
            start: filters.published_after,
            end: filters.published_before,
        }
    }

    fn overlaps(self, other: Self) -> bool {
        let before = |end: Option<Timestamp>, start: Option<Timestamp>| matches!((end, start), (Some(end), Some(start)) if end < start);
        !before(self.end, other.start) && !before(other.end, self.start)
    }

    fn contains(self, inner: Self) -> bool {
        let start_ok = self
            .start
            .is_none_or(|outer| inner.start.is_some_and(|start| start >= outer));
        let end_ok = self
            .end
            .is_none_or(|outer| inner.end.is_some_and(|end| end <= outer));
        start_ok && end_ok
    }

    fn same(self, other: Self) -> bool {
        self.start == other.start && self.end == other.end
    }
}

impl ChannelListCoverageV1 {
    pub fn relate(&self, evidence: &Self) -> CoverageRelation {
        if self.channel_id != evidence.channel_id
            || self.filters.include_upcoming != evidence.filters.include_upcoming
        {
            return CoverageRelation::Disjoint;
        }
        let candidate = TimeRange::of(&self.filters);
        let covered = TimeRange::of(&evidence.filters);
        if !candidate.overlaps(covered) {
            return CoverageRelation::Disjoint;
        }
        if candidate.same(covered) {
            return CoverageRelation::Equal;
        }
        if covered.contains(candidate) && evidence.exhausted {
            return CoverageRelation::Covers;
        }
        if candidate.contains(covered) && self.exhausted {
            return CoverageRelation::CoveredBy;
        }
        CoverageRelation::Disjoint
    }

    pub fn covers_video(&self, video: &VideoListItemV1) -> bool {
        self.covers_publication(&video.channel_id, video.published_at, video.scheduled_for)
    }

    pub fn covers_publication(
        &self,
        channel_id: &str,
        published_at: Option<Timestamp>,
        scheduled_for: Option<Timestamp>,
    ) -> bool {
        if self.channel_id != channel_id {
            return false;
        }
        let upcoming_only = published_at.is_none() && scheduled_for.is_some();
        if upcoming_only && !self.filters.include_upcoming {
            return false;
        }
        let filters = &self.filters;
        match published_at {
            None => filters.published_after.is_none() && filters.published_before.is_none(),
            Some(published_at) => {
                filters
                    .published_after
                    .is_none_or(|after| published_at >= after)
                    && filters
                        .published_before
                        .is_none_or(|before| published_at <= before)
            }
        }
    }
}

impl ShortsListCoverageV1 {
    pub fn relate(&self, evidence: &Self) -> CoverageRelation {
        if self.channel_id != evidence.channel_id {
            return CoverageRelation::Disjoint;
        }
        match (self.exhausted, evidence.exhausted) {
            (true, true) => CoverageRelation::Equal,
            (_, true) => CoverageRelation::Covers,
            (true, false) => CoverageRelation::CoveredBy,
            (false, false)
                if self.cursor_start == evidence.cursor_start
                    && self.cursor_end == evidence.cursor_end =>
            {
                CoverageRelation::Equal
            }
            (false, false) => CoverageRelation::Disjoint,
        }
    }

    pub fn covers_video(&self, video: &VideoListItemV1) -> bool {
        self.covers_channel(&video.channel_id)
    }

    pub fn covers_channel(&self, channel_id: &str) -> bool {
        self.channel_id == channel_id
    }
}
