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
        let mut minutes: Vec<u16> = Vec::with_capacity(targets.len() + 1);
        for &minute in targets {
            if minute > 0 && !minutes.contains(&minute) {
                minutes.push(minute);
            }
        }
        if minutes.is_empty() {
            return Self::default();
        }
        minutes.sort_unstable_by(|left, right| right.cmp(left));
        if !minutes.contains(&FALLBACK_TARGET) {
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
        let crossed: Vec<i64> = self
            .0
            .iter()
            .map(|&target| i64::from(target))
            .filter(|&target| current == target || (current < target && target <= previous))
            .collect();
        let recent =
            |target: i64| target == current || start - Duration::minutes(target) >= window.recent;
        crossed
            .iter()
            .copied()
            .find(|&target| recent(target))
            .or_else(|| crossed.last().copied())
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
