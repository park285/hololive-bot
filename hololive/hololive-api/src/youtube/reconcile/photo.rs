use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{Provider, sha256_hex};

use super::{Application, EntityKind, Outcome};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub change_min_observations: i32,
    pub change_stability: Duration,
}

impl Policy {
    pub const fn change_enabled(self) -> bool {
        self.change_min_observations >= 2 && !self.change_stability.is_zero()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PhotoKind {
    Avatar,
    Banner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown photo kind")]
pub struct ParsePhotoKindError;

impl PhotoKind {
    pub const ALL: [Self; 2] = [Self::Avatar, Self::Banner];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Avatar => "avatar",
            Self::Banner => "banner",
        }
    }
}

impl std::str::FromStr for PhotoKind {
    type Err = ParsePhotoKindError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.label() == label)
            .ok_or(ParsePhotoKindError)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub kind: PhotoKind,
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub stable_media_id: String,
    pub content_fingerprint: String,
}

impl Variant {
    pub fn identity(&self) -> Option<String> {
        if !self.stable_media_id.is_empty() {
            return Some(format!("id:{}", self.stable_media_id));
        }
        (!self.content_fingerprint.is_empty()).then(|| format!("fp:{}", self.content_fingerprint))
    }

    fn area(&self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub channel_id: String,
    pub provider: Provider,
    pub variants: Vec<Variant>,
    pub complete: bool,
    pub observation_id: i64,
    pub scheduled_for: SystemTime,
    pub effective_at: SystemTime,
    pub received_at: SystemTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canonical {
    pub identity: String,
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub effective_at: Option<SystemTime>,
    pub candidate_identity: String,
    pub candidate_url: String,
    pub candidate_width: i32,
    pub candidate_height: i32,
    pub candidate_slots: i16,
    pub candidate_first_scheduled_for: Option<SystemTime>,
    pub candidate_last_scheduled_for: Option<SystemTime>,
    pub candidate_first_received_at: Option<SystemTime>,
}

impl Canonical {
    fn reset_candidate(&mut self) {
        self.candidate_identity.clear();
        self.candidate_url.clear();
        self.candidate_width = 0;
        self.candidate_height = 0;
        self.candidate_slots = 0;
        self.candidate_first_scheduled_for = None;
        self.candidate_last_scheduled_for = None;
        self.candidate_first_received_at = None;
    }

    fn settled_at(&self) -> Option<SystemTime> {
        self.effective_at.filter(|_| !self.identity.is_empty())
    }

    fn track(&mut self, chosen: &Variant, identity: String, sample: &Sample) {
        if self.candidate_identity == identity {
            self.candidate_slots = self.candidate_slots.saturating_add(1);
        } else {
            self.candidate_identity = identity;
            self.candidate_slots = 1;
            self.candidate_first_scheduled_for = Some(sample.scheduled_for);
            self.candidate_first_received_at = Some(sample.received_at);
        }
        self.candidate_last_scheduled_for = Some(sample.scheduled_for);
        self.candidate_url.clone_from(&chosen.url);
        self.candidate_width = chosen.width;
        self.candidate_height = chosen.height;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub channel_id: String,
    pub kinds: BTreeMap<PhotoKind, Canonical>,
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
    pub field: PhotoKind,
    pub existing_value_sha256: String,
    pub attempted_value_sha256: String,
}

impl Conflict {
    fn new(field: PhotoKind, existing: &str, attempted: &str) -> Self {
        Self {
            field,
            existing_value_sha256: sha256_hex(existing.as_bytes()),
            attempted_value_sha256: sha256_hex(attempted.as_bytes()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub sample: Sample,
    pub head: Head,
    pub write_product: BTreeMap<PhotoKind, Canonical>,
    pub conflicts: Vec<Conflict>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReduceError {
    #[error("channel photo reducer received empty channel id")]
    EmptyChannelId,
    #[error("photo URL must be an absolute HTTPS URL")]
    InsecureUrl,
}

fn stored_url(raw: &str) -> Result<(), ReduceError> {
    let parsed = reqwest::Url::parse(raw).map_err(|_| ReduceError::InsecureUrl)?;
    let valid = parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|host| !host.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none();
    if valid {
        Ok(())
    } else {
        Err(ReduceError::InsecureUrl)
    }
}

struct Chosen {
    variant: Variant,
    identity: String,
}

fn choose(kind: PhotoKind, variants: &[Variant]) -> Result<Option<Chosen>, Conflict> {
    let mut identified = variants
        .iter()
        .filter_map(|variant| variant.identity().map(|identity| (variant, identity)));
    let Some((mut chosen, identity)) = identified.next() else {
        return Ok(None);
    };
    for (variant, other) in identified {
        if other != identity {
            return Err(Conflict::new(kind, &identity, &other));
        }
        if variant.area() > chosen.area() {
            chosen = variant;
        }
    }
    Ok(Some(Chosen {
        variant: chosen.clone(),
        identity,
    }))
}

struct Run<'a> {
    sample: &'a Sample,
    policy: Policy,
    applications: Vec<Application>,
    conflicts: Vec<Conflict>,
}

impl Run<'_> {
    fn record(&mut self, kind: PhotoKind, outcome: Outcome) {
        let key = format!("{}/{}", self.sample.channel_id, kind.label());
        self.applications
            .push(Application::new(EntityKind::ChannelPhoto, key, outcome));
    }

    fn conflict(&mut self, conflict: Conflict) {
        self.record(conflict.field, Outcome::Conflict);
        self.conflicts.push(conflict);
    }

    fn kind(&mut self, current: &mut Canonical, kind: PhotoKind, variants: &[Variant]) -> bool {
        let chosen = match choose(kind, variants) {
            Ok(Some(chosen)) => chosen,
            Ok(None) => return false,
            Err(conflict) => {
                self.conflict(conflict);
                return false;
            }
        };
        if let Some(settled_at) = current.settled_at() {
            if self.sample.effective_at < settled_at {
                self.record(kind, Outcome::OlderRetained);
                return false;
            }
            if self.sample.effective_at == settled_at && current.identity != chosen.identity {
                self.conflict(Conflict::new(kind, &current.identity, &chosen.identity));
                return false;
            }
        }
        if current.identity == chosen.identity {
            current.reset_candidate();
            self.record(kind, Outcome::CanonicalUnchanged);
            return false;
        }
        self.change(current, kind, chosen)
    }

    fn pending(&self, current: &Canonical) -> bool {
        i32::from(current.candidate_slots) < self.policy.change_min_observations
            || current
                .candidate_first_received_at
                .is_none_or(|first| self.sample.received_at < first + self.policy.change_stability)
    }

    fn change(&mut self, current: &mut Canonical, kind: PhotoKind, chosen: Chosen) -> bool {
        if !self.policy.change_enabled() {
            self.record(kind, Outcome::ChangeDisabled);
            return false;
        }
        if !self.sample.complete {
            self.record(kind, Outcome::ChangePending);
            return false;
        }
        let replayed = current.candidate_last_scheduled_for == Some(self.sample.scheduled_for)
            && current.candidate_identity == chosen.identity;
        if replayed {
            return false;
        }
        let Chosen { variant, identity } = chosen;
        current.track(&variant, identity, self.sample);
        if self.pending(current) {
            self.record(kind, Outcome::ChangePending);
            return false;
        }
        current.identity = std::mem::take(&mut current.candidate_identity);
        current.url = variant.url;
        current.width = variant.width;
        current.height = variant.height;
        current.effective_at = Some(self.sample.effective_at);
        current.reset_candidate();
        self.record(kind, Outcome::Applied);
        true
    }
}

pub fn reduce(
    state: &State,
    mut evidence: Evidence,
    policy: Policy,
) -> Result<Decision, ReduceError> {
    if evidence.sample.channel_id.is_empty() {
        return Err(ReduceError::EmptyChannelId);
    }
    evidence.sample.provider = evidence.provider;
    evidence.sample.observation_id = evidence.observation_id;
    let sample = evidence.sample;
    for variant in &sample.variants {
        stored_url(&variant.url)?;
    }
    let mut head = state.head.clone();
    head.channel_id.clone_from(&sample.channel_id);
    let mut run = Run {
        sample: &sample,
        policy,
        applications: Vec::with_capacity(4),
        conflicts: Vec::with_capacity(2),
    };
    let mut write_product = BTreeMap::new();
    for kind in PhotoKind::ALL {
        let variants: Vec<Variant> = sample
            .variants
            .iter()
            .filter(|variant| variant.kind == kind)
            .cloned()
            .collect();
        if variants.is_empty() {
            continue;
        }
        let current = head.kinds.entry(kind).or_default();
        if run.kind(current, kind, &variants) {
            write_product.insert(kind, current.clone());
        }
    }
    let Run {
        applications,
        conflicts,
        ..
    } = run;
    Ok(Decision {
        sample,
        head,
        write_product,
        conflicts,
        applications,
    })
}
