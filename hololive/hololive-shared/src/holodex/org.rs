use std::fmt;
use std::str::FromStr;

use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Org {
    Hololive,
    VSpo,
    Stellive,
    Independents,
    All,
}

pub const SUPPORTED_ORG_PARAMS: [&str; 5] = ["hololive", "vspo", "stellive", "independents", "all"];

const ALL_TARGETS: [Org; 4] = [Org::Hololive, Org::VSpo, Org::Stellive, Org::Independents];

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("invalid stream org parameter: {0}")]
pub struct InvalidOrg(pub String);

impl FromStr for Org {
    type Err = InvalidOrg;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match normalize(text).as_str() {
            "" | "holo" | "hololive" => Ok(Self::Hololive),
            "vspo" => Ok(Self::VSpo),
            "stellive" => Ok(Self::Stellive),
            "indie" | "independents" => Ok(Self::Independents),
            "all" => Ok(Self::All),
            _ => Err(InvalidOrg(text.trim().to_owned())),
        }
    }
}

impl Org {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hololive => "Hololive",
            Self::VSpo => "VSpo",
            Self::Stellive => "Stellive",
            Self::Independents => "Independents",
            Self::All => "all",
        }
    }

    pub(super) const fn targets(self) -> &'static [Self] {
        match self {
            Self::All => &ALL_TARGETS,
            Self::Hololive => &[Self::Hololive],
            Self::VSpo => &[Self::VSpo],
            Self::Stellive => &[Self::Stellive],
            Self::Independents => &[Self::Independents],
        }
    }

    pub(super) fn includes(self, channel_org: &str) -> bool {
        self == Self::All || normalize(channel_org) == normalize(self.name())
    }

    pub(super) fn live_cache_key(self) -> String {
        match self {
            Self::Hololive => "live_streams".to_owned(),
            other => format!("live_streams_{}", other.name().to_lowercase()),
        }
    }

    pub(super) fn upcoming_cache_key(self, hours: u32) -> String {
        match self {
            Self::Hololive => format!("upcoming_streams_{hours}"),
            other => format!("upcoming_streams_{}_{hours}", other.name().to_lowercase()),
        }
    }
}

impl fmt::Display for Org {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

fn normalize(org: &str) -> String {
    let lower = org.trim().to_lowercase();
    match lower.strip_suffix('!') {
        Some(stripped) => stripped.to_owned(),
        None => lower,
    }
}
