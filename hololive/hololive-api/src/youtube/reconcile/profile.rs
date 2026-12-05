use std::error::Error;
use std::fmt;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{Provider, sha256_hex};

use super::{Application, EntityKind, Outcome};

mod normalize;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub clear_min_observations: i32,
    pub clear_stability: Duration,
}

impl Policy {
    pub const fn clear_enabled(self) -> bool {
        self.clear_min_observations >= 2 && !self.clear_stability.is_zero()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProfileField {
    Handle,
    Description,
    Country,
    JoinedDate,
}

impl ProfileField {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Handle => "handle",
            Self::Description => "description",
            Self::Country => "country",
            Self::JoinedDate => "joined_date",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub channel_id: String,
    pub provider: Provider,
    pub handle: Option<String>,
    pub description: Option<String>,
    pub country: Option<String>,
    pub joined_date: Option<String>,
    pub complete: bool,
    pub observation_id: i64,
    pub scheduled_for: SystemTime,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
}

impl Sample {
    const fn field(&self, field: ProfileField) -> Option<&String> {
        match field {
            ProfileField::Handle => self.handle.as_ref(),
            ProfileField::Description => self.description.as_ref(),
            ProfileField::Country => self.country.as_ref(),
            ProfileField::JoinedDate => self.joined_date.as_ref(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CanonicalField {
    pub value: Option<String>,
    pub effective_at: Option<SystemTime>,
    pub empty_slots: i16,
    pub empty_first_scheduled_for: Option<SystemTime>,
    pub empty_last_scheduled_for: Option<SystemTime>,
    pub empty_first_received_at: Option<SystemTime>,
}

impl CanonicalField {
    const fn reset_empty(&mut self) {
        self.empty_slots = 0;
        self.empty_first_scheduled_for = None;
        self.empty_last_scheduled_for = None;
        self.empty_first_received_at = None;
    }

    fn older_than(&self, at: SystemTime) -> bool {
        self.effective_at
            .is_some_and(|effective_at| at < effective_at)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub channel_id: String,
    pub handle: CanonicalField,
    pub description: CanonicalField,
    pub country: CanonicalField,
    pub joined_date: CanonicalField,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub channel_id: String,
    pub head: Head,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub observation_id: i64,
    pub provider: Provider,
    pub sample: Sample,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub field: ProfileField,
    pub existing_value_sha256: String,
    pub attempted_value_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub sample: Sample,
    pub head: Head,
    pub write_head: bool,
    pub conflicts: Vec<Conflict>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReduceError {
    UnsupportedProvider,
    EmptyChannelId,
}

impl fmt::Display for ReduceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::UnsupportedProvider => "channel profile reducer received unsupported provider",
            Self::EmptyChannelId => "channel profile reducer received empty channel id",
        })
    }
}

impl Error for ReduceError {}

struct Run<'a> {
    sample: &'a Sample,
    policy: Policy,
    applications: Vec<Application>,
    conflicts: Vec<Conflict>,
}

impl Run<'_> {
    fn record(&mut self, field: ProfileField, outcome: Outcome) {
        let key = format!("{}/{}", self.sample.channel_id, field.label());
        self.applications
            .push(Application::new(EntityKind::ChannelProfile, key, outcome));
    }

    fn conflict(&mut self, field: ProfileField, existing: &str, attempted: &str) {
        self.conflicts.push(Conflict {
            field,
            existing_value_sha256: sha256_hex(existing.as_bytes()),
            attempted_value_sha256: sha256_hex(attempted.as_bytes()),
        });
        self.record(field, Outcome::Conflict);
    }

    fn handle(&mut self, current: &mut CanonicalField) -> bool {
        let Some(raw) = self.sample.handle.as_deref() else {
            return false;
        };
        let Some(value) = normalize::handle(raw) else {
            self.record(ProfileField::Handle, Outcome::InvalidRetained);
            return false;
        };
        self.apply_newer(current, value, ProfileField::Handle)
    }

    fn clearable(&mut self, current: &mut CanonicalField, field: ProfileField) -> bool {
        let Some(raw) = self.sample.field(field) else {
            return false;
        };
        let Some(value) = normalize::clearable(field, raw) else {
            self.record(field, Outcome::InvalidRetained);
            return false;
        };
        if !value.is_empty() {
            current.reset_empty();
            return self.apply_newer(current, value, field);
        }
        let holds_value = current
            .value
            .as_ref()
            .is_some_and(|value| !value.is_empty());
        if holds_value && !self.policy.clear_enabled() {
            self.record(field, Outcome::ClearDisabled);
            return false;
        }
        self.track_empty(current, field)
    }

    fn joined(&mut self, current: &mut CanonicalField) -> bool {
        let Some(raw) = self.sample.joined_date.as_deref() else {
            return false;
        };
        let Some(value) = normalize::joined_date(raw) else {
            self.record(ProfileField::JoinedDate, Outcome::InvalidRetained);
            return false;
        };
        let Some(existing) = current.value.clone().filter(|existing| *existing != value) else {
            return self.apply_newer(current, value, ProfileField::JoinedDate);
        };
        if current.older_than(self.sample.effective_at) {
            self.record(ProfileField::JoinedDate, Outcome::OlderRetained);
        } else {
            self.conflict(ProfileField::JoinedDate, &existing, &value);
        }
        false
    }

    fn apply_newer(
        &mut self,
        current: &mut CanonicalField,
        value: String,
        field: ProfileField,
    ) -> bool {
        let Some(existing) = current.value.clone() else {
            return self.assign(current, value, field);
        };
        if current.older_than(self.sample.effective_at) {
            self.record(field, Outcome::OlderRetained);
            return false;
        }
        if current.effective_at == Some(self.sample.effective_at) && existing != value {
            self.conflict(field, &existing, &value);
            return false;
        }
        if existing == value {
            return false;
        }
        self.assign(current, value, field)
    }

    fn assign(&mut self, current: &mut CanonicalField, value: String, field: ProfileField) -> bool {
        current.value = Some(value);
        current.effective_at = Some(self.sample.effective_at);
        self.record(field, Outcome::Applied);
        true
    }

    fn count_empty(&self, current: &mut CanonicalField) -> bool {
        let scheduled_for = self.sample.scheduled_for;
        if current.empty_last_scheduled_for == Some(scheduled_for) {
            return false;
        }
        if current.empty_first_scheduled_for.is_none() {
            current.empty_slots = 1;
            current.empty_first_scheduled_for = Some(scheduled_for);
            current.empty_first_received_at = Some(self.sample.received_at);
        } else {
            current.empty_slots = current.empty_slots.saturating_add(1);
        }
        current.empty_last_scheduled_for = Some(scheduled_for);
        true
    }

    fn stable(&self, current: &CanonicalField) -> bool {
        i32::from(current.empty_slots) >= self.policy.clear_min_observations
            && current
                .empty_first_received_at
                .is_some_and(|first| self.sample.received_at >= first + self.policy.clear_stability)
    }

    fn track_empty(&mut self, current: &mut CanonicalField, field: ProfileField) -> bool {
        if !self.sample.complete {
            self.record(field, Outcome::ClearPending);
            return false;
        }
        if !self.count_empty(current) {
            return false;
        }
        if !self.policy.clear_enabled() {
            self.record(field, Outcome::ClearDisabled);
        } else if self.stable(current) {
            current.value = Some(String::new());
            current.effective_at = Some(self.sample.effective_at);
            current.reset_empty();
            self.record(field, Outcome::Cleared);
        } else {
            self.record(field, Outcome::ClearPending);
        }
        true
    }
}

pub fn reduce(
    state: &State,
    mut evidence: Evidence,
    policy: Policy,
) -> Result<Decision, ReduceError> {
    if evidence.provider != Provider::YouTubeJs {
        return Err(ReduceError::UnsupportedProvider);
    }
    if evidence.sample.channel_id.is_empty() {
        return Err(ReduceError::EmptyChannelId);
    }
    evidence.sample.provider = evidence.provider;
    evidence.sample.observation_id = evidence.observation_id;
    let sample = evidence.sample;
    let mut head = state.head.clone();
    head.channel_id.clone_from(&sample.channel_id);
    let mut run = Run {
        sample: &sample,
        policy,
        applications: Vec::with_capacity(4),
        conflicts: Vec::with_capacity(2),
    };
    let handle = run.handle(&mut head.handle);
    let description = run.clearable(&mut head.description, ProfileField::Description);
    let country = run.clearable(&mut head.country, ProfileField::Country);
    let joined = run.joined(&mut head.joined_date);
    let Run {
        applications,
        conflicts,
        ..
    } = run;
    Ok(Decision {
        write_head: handle || description || country || joined,
        head,
        conflicts,
        applications,
        sample,
    })
}
