use time::{Duration, OffsetDateTime};

#[cfg(test)]
mod tests;

const DEFAULT_TARGETS: [u16; 3] = [5, 3, 1];
const FALLBACK_TARGET: u16 = 1;
const DEFAULT_LOOKBACK: Duration = Duration::MINUTE;
const MINIMUM_WINDOW: Duration = Duration::SECOND;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy(Vec<u16>);

impl Default for Policy {
    fn default() -> Self {
        Self(DEFAULT_TARGETS.to_vec())
    }
}

impl Policy {
    pub fn new(targets: &[u16]) -> Self {
        let mut minutes = Vec::with_capacity(targets.len() + 1);
        minutes.extend(targets.iter().copied().filter(|&minute| minute > 0));
        if minutes.is_empty() {
            return Self::default();
        }
        minutes.sort_unstable_by(|left, right| right.cmp(left));
        minutes.dedup();
        if minutes.last() != Some(&FALLBACK_TARGET) {
            minutes.push(FALLBACK_TARGET);
        }
        Self(minutes)
    }

    pub fn minutes(&self) -> &[u16] {
        &self.0
    }

    pub fn contains(&self, minute: i64) -> bool {
        self.0.iter().any(|&target| i64::from(target) == minute)
    }

    pub fn primary(&self) -> i64 {
        self.0.first().map_or_else(
            || i64::from(DEFAULT_TARGETS[0]),
            |&minute| i64::from(minute),
        )
    }

    pub fn crossed_target(&self, start: OffsetDateTime, window: &Window) -> Option<i64> {
        if window.start >= window.end {
            return None;
        }
        let current = minutes_until(start, window.end);
        let previous = minutes_until(start, window.start);
        if previous <= current {
            return self.contains(current).then_some(current);
        }
        let mut last = None;
        for &minute in &self.0 {
            let target = i64::from(minute);
            if !(current..=previous).contains(&target) {
                continue;
            }
            if target == current || start - Duration::minutes(target) >= window.recent {
                return Some(target);
            }
            last = Some(target);
        }
        last
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start: OffsetDateTime,
    pub end: OffsetDateTime,
    pub recent: OffsetDateTime,
    pub capped: bool,
    pub initial: bool,
}

impl Window {
    pub fn resolve(
        previous: Option<OffsetDateTime>,
        now: OffsetDateTime,
        lookback: Duration,
    ) -> Self {
        let lookback = if lookback.is_positive() {
            lookback
        } else {
            DEFAULT_LOOKBACK
        };
        let earliest = now - lookback;
        let mut window = Self {
            start: earliest,
            end: now,
            recent: earliest,
            capped: true,
            initial: previous.is_none(),
        };
        if let Some(previous) = previous {
            if previous >= now {
                window.start = now - MINIMUM_WINDOW;
                return window;
            }
            if previous > earliest {
                window.start = previous;
                window.capped = false;
            }
        }
        if window.start >= now {
            window.start = now - MINIMUM_WINDOW;
        }
        window
    }
}

pub fn minutes_until(start: OffsetDateTime, now: OffsetDateTime) -> i64 {
    let seconds = (start - now).whole_seconds();
    if seconds <= 0 { 0 } else { seconds / 60 }
}

pub fn schedule_change_message(previous: OffsetDateTime, current: OffsetDateTime) -> &'static str {
    match previous.cmp(&current) {
        std::cmp::Ordering::Less => "일정이 늦춰졌습니다.",
        std::cmp::Ordering::Greater => "일정이 앞당겨졌습니다.",
        std::cmp::Ordering::Equal => "",
    }
}
