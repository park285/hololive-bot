use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::admin::scheduleposter) struct InlineData {
    data: String,
    #[serde(rename = "mimeType")]
    mime_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::admin::scheduleposter) struct Part {
    #[serde(rename = "inlineData", skip_serializing_if = "Option::is_none")]
    inline_data: Option<InlineData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl Part {
    pub(in crate::admin::scheduleposter) fn text(text: impl Into<String>) -> Self {
        Self {
            inline_data: None,
            text: Some(text.into()),
        }
    }

    pub(in crate::admin::scheduleposter) fn bytes(data: &[u8], mime_type: &str) -> Self {
        Self {
            inline_data: Some(InlineData {
                data: STANDARD.encode(data),
                mime_type: mime_type.to_owned(),
            }),
            text: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::admin::scheduleposter) struct Content {
    parts: Vec<Part>,
    role: &'static str,
}

impl Content {
    pub(in crate::admin::scheduleposter) const fn user(parts: Vec<Part>) -> Self {
        Self {
            parts,
            role: "user",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(in crate::admin::scheduleposter) struct Schema {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<&'static str>,
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    pub enumeration: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<Self>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<&'static str, Self>,
    #[serde(rename = "propertyOrdering", skip_serializing_if = "Vec::is_empty")]
    pub property_ordering: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<&'static str>,
    #[serde(rename = "type")]
    pub kind: &'static str,
}

impl Schema {
    pub(in crate::admin::scheduleposter) fn string(description: &'static str) -> Self {
        Self {
            description: Some(description),
            kind: "STRING",
            ..Self::default()
        }
    }

    pub(in crate::admin::scheduleposter) fn nullable_string(description: &'static str) -> Self {
        Self {
            nullable: Some(true),
            ..Self::string(description)
        }
    }

    pub(in crate::admin::scheduleposter) fn string_list(description: &'static str) -> Self {
        Self {
            description: Some(description),
            items: Some(Box::new(Self {
                kind: "STRING",
                ..Self::default()
            })),
            kind: "ARRAY",
            ..Self::default()
        }
    }

    pub(in crate::admin::scheduleposter) fn enumeration(values: Vec<&'static str>) -> Self {
        Self {
            enumeration: Some(values),
            kind: "STRING",
            ..Self::default()
        }
    }

    pub(in crate::admin::scheduleposter) fn object(
        fields: &[&'static str],
        properties: impl IntoIterator<Item = (&'static str, Self)>,
    ) -> Self {
        Self {
            properties: properties.into_iter().collect(),
            property_ordering: fields.to_vec(),
            required: fields.to_vec(),
            kind: "OBJECT",
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(in crate::admin::scheduleposter) struct ThinkingConfig {
    #[serde(rename = "thinkingLevel")]
    pub level: &'static str,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::admin::scheduleposter) struct GenerationConfig {
    #[serde(rename = "candidateCount")]
    pub candidate_count: i32,
    #[serde(rename = "responseMimeType")]
    pub response_mime_type: &'static str,
    #[serde(rename = "responseSchema")]
    pub response_schema: Schema,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(rename = "thinkingConfig")]
    pub thinking_config: ThinkingConfig,
    #[serde(skip)]
    pub system_instruction: String,
}

#[derive(Serialize)]
struct Body<'a> {
    contents: &'a [Content],
    #[serde(rename = "continuationToken", skip_serializing_if = "Option::is_none")]
    continuation_token: Option<&'a str>,
    #[serde(rename = "generationConfig")]
    generation_config: &'a GenerationConfig,
    #[serde(rename = "systemInstruction")]
    system_instruction: Content,
}

pub(super) fn encode(
    contents: &[Content],
    config: &GenerationConfig,
    continuation_token: Option<&str>,
) -> Vec<u8> {
    let body = Body {
        contents,
        continuation_token,
        generation_config: config,
        system_instruction: Content::user(vec![Part::text(config.system_instruction.clone())]),
    };
    let json = serde_json::to_string(&body).unwrap_or_default();
    let mut escaped = String::with_capacity(json.len() + 1);
    for c in json.chars() {
        match c {
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '&' => escaped.push_str("\\u0026"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            other => escaped.push(other),
        }
    }
    escaped.push('\n');
    escaped.into_bytes()
}
