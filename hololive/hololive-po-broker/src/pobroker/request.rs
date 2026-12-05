use hyper::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Close,
    Session,
    Challenge,
    Activate,
    Mint,
}

impl Route {
    pub(super) fn find(method: &Method, path: &str) -> Option<Self> {
        match (path, method) {
            ("/v1/session", &Method::DELETE) => Some(Self::Close),
            ("/v1/session", &Method::POST) => Some(Self::Session),
            ("/v1/challenge", &Method::POST) => Some(Self::Challenge),
            ("/v1/activate", &Method::POST) => Some(Self::Activate),
            ("/v1/mint", &Method::POST) => Some(Self::Mint),
            _ => None,
        }
    }

    pub(super) fn decode(self, data: &[u8]) -> Option<Body> {
        Some(match self {
            Self::Close => Body::Close(decode(data)?),
            Self::Session => Body::Session(decode(data)?),
            Self::Challenge => Body::Challenge(decode(data)?),
            Self::Activate => Body::Activate(decode(data)?),
            Self::Mint => Body::Mint(decode(data)?),
        })
    }
}

fn decode<T: DeserializeOwned + Default>(data: &[u8]) -> Option<T> {
    serde_json::from_slice::<Option<T>>(data)
        .ok()
        .map(Option::unwrap_or_default)
}

fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) enum Body {
    Close(Envelope),
    Session(SessionRequest),
    Challenge(ChallengeRequest),
    Activate(ActivateRequest),
    Mint(MintRequest),
}

impl Body {
    pub(super) fn envelope(&self) -> (i64, &str) {
        match self {
            Self::Close(body) => (body.protocol_version, &body.generation),
            Self::Session(body) => (body.protocol_version, &body.generation),
            Self::Challenge(body) => (body.protocol_version, &body.generation),
            Self::Activate(body) => (body.protocol_version, &body.generation),
            Self::Mint(body) => (body.protocol_version, &body.generation),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Envelope {
    #[serde(deserialize_with = "nullable")]
    pub(super) protocol_version: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) generation: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct SessionRequest {
    #[serde(deserialize_with = "nullable")]
    pub(super) protocol_version: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) generation: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) user_agent: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct ChallengeRequest {
    #[serde(deserialize_with = "nullable")]
    pub(super) protocol_version: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) generation: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) program: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) global_name: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) interpreter: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct ActivateRequest {
    #[serde(deserialize_with = "nullable")]
    pub(super) protocol_version: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) generation: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) integrity_token: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) valid_for_ms: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct MintRequest {
    #[serde(deserialize_with = "nullable")]
    pub(super) protocol_version: i64,
    #[serde(deserialize_with = "nullable")]
    pub(super) generation: String,
    #[serde(deserialize_with = "nullable")]
    pub(super) video_id: String,
}
