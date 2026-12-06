use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};

use super::MODEL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Low,
    Medium,
    High,
    UltraHigh,
}

impl Resolution {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::UltraHigh => "ultra_high",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text(String),
    Image {
        mime: String,
        data: Vec<u8>,
        resolution: Option<Resolution>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Text(String),
    Contents(Vec<Content>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    Choice {
        instructions: String,
        criteria: Vec<(String, String)>,
    },
    Noul {
        instructions: String,
        true_description: String,
        false_description: String,
    },
}

impl Question {
    pub fn choice<K: Into<String>, V: Into<String>>(
        instructions: impl Into<String>,
        criteria: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let sorted: BTreeMap<String, String> = criteria
            .into_iter()
            .map(|(choice, description)| (choice.into(), description.into()))
            .collect();
        Self::Choice {
            instructions: instructions.into(),
            criteria: sorted.into_iter().collect(),
        }
    }

    pub fn noul(
        instructions: impl Into<String>,
        true_description: impl Into<String>,
        false_description: impl Into<String>,
    ) -> Self {
        Self::Noul {
            instructions: instructions.into(),
            true_description: true_description.into(),
            false_description: false_description.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    input: Input,
    questions: Vec<(String, Question)>,
}

impl Request {
    pub const fn new(input: Input) -> Self {
        Self {
            input,
            questions: Vec::new(),
        }
    }

    #[must_use]
    pub fn question(mut self, name: impl Into<String>, question: Question) -> Self {
        let name = name.into();
        match self
            .questions
            .iter_mut()
            .find(|(existing, _)| *existing == name)
        {
            Some(slot) => slot.1 = question,
            None => self.questions.push((name, question)),
        }
        self
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }
}

impl Serialize for Request {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("model", MODEL)?;
        map.serialize_entry("input", &self.input)?;
        map.serialize_entry("questions", &Questions(&self.questions))?;
        map.end()
    }
}

impl Serialize for Input {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::Contents(contents) => {
                let mut seq = serializer.serialize_seq(Some(contents.len()))?;
                for content in contents {
                    seq.serialize_element(content)?;
                }
                seq.end()
            }
        }
    }
}

impl Serialize for Content {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self {
            Self::Text(text) => {
                map.serialize_entry("type", "text")?;
                map.serialize_entry("text", text)?;
            }
            Self::Image {
                mime,
                data,
                resolution,
            } => {
                map.serialize_entry("type", "image")?;
                map.serialize_entry("mime_type", mime)?;
                map.serialize_entry("data", &STANDARD.encode(data))?;
                if let Some(resolution) = resolution {
                    map.serialize_entry("resolution", resolution.as_str())?;
                }
            }
        }
        map.end()
    }
}

struct Questions<'a>(&'a [(String, Question)]);

impl Serialize for Questions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, question) in self.0 {
            map.serialize_entry(name, question)?;
        }
        map.end()
    }
}

struct Pairs<'a>(&'a [(String, String)]);

impl Serialize for Pairs<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct NoulCriteria<'a> {
    true_description: &'a str,
    false_description: &'a str,
}

impl Serialize for Question {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        match self {
            Self::Choice {
                instructions,
                criteria,
            } => {
                map.serialize_entry("type", "choice")?;
                map.serialize_entry("instructions", instructions)?;
                map.serialize_entry("criteria", &Pairs(criteria))?;
            }
            Self::Noul {
                instructions,
                true_description,
                false_description,
            } => {
                map.serialize_entry("type", "noul")?;
                map.serialize_entry("instructions", instructions)?;
                map.serialize_entry(
                    "criteria",
                    &NoulCriteria {
                        true_description,
                        false_description,
                    },
                )?;
            }
        }
        map.end()
    }
}
