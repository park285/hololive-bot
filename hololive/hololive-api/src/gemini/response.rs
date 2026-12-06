use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Answer {
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    pub noul: Option<f64>,
    pub choice: Option<String>,
    pub confidence: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub probabilities: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Feedback {
    pub block_reason: Option<String>,
}

impl Feedback {
    pub fn blocked(&self) -> bool {
        self.block_reason
            .as_deref()
            .is_some_and(|reason| !reason.is_empty())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Usage {
    #[serde(deserialize_with = "nullable")]
    pub total_input_tokens: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(
    default,
    bound(deserialize = "A: DeserializeOwned + Default, F: DeserializeOwned + Default")
)]
pub struct Outcome<A, F> {
    #[serde(deserialize_with = "nullable")]
    pub answers: A,
    #[serde(deserialize_with = "nullable")]
    pub usage: Usage,
    #[serde(deserialize_with = "nullable")]
    pub prompt_feedback: F,
}

pub type Response = Outcome<BTreeMap<String, Answer>, Feedback>;
