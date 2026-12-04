use serde::{Deserialize, Serialize};

use super::coverage::{ChannelPhotoCoverageV1, ChannelProfileCoverageV1};
use super::error::{Checked, reject};
use super::text::{valid_sha256_hex, validate_optional_text};
use super::url::validate_https_url;

const MAX_PHOTO_VARIANTS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FieldValue<T> {
    pub present: bool,
    pub value: T,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelProfileV1 {
    pub channel_id: String,
    pub handle: FieldValue<String>,
    pub description: FieldValue<String>,
    pub country: FieldValue<String>,
    pub joined_date: FieldValue<String>,
    pub coverage: ChannelProfileCoverageV1,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhotoVariantV1 {
    pub kind: String,
    pub url: String,
    pub width: i64,
    pub height: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stable_media_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_fingerprint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelPhotoV1 {
    pub channel_id: String,
    pub variants: Vec<PhotoVariantV1>,
    pub coverage: ChannelPhotoCoverageV1,
}

impl ChannelProfileV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("channel profile channel does not match subject");
        }
        self.coverage.normalize(subject)?;
        let fields = [
            ("handle", "handle", &self.handle, 256),
            ("description", "description", &self.description, 4096),
            ("country", "country", &self.country, 50),
            ("joined date", "joined_date", &self.joined_date, 256),
        ];
        for (name, _, field, limit) in fields {
            if !field.present && !field.value.is_empty() {
                return reject(format!("absent profile field {name} contains a value"));
            }
            if field.value.len() > limit {
                return reject(format!("profile field {name} exceeds {limit} bytes"));
            }
        }
        let covered = &self.coverage.fields;
        if let Some((_, key, _, _)) = fields
            .iter()
            .find(|(_, key, field, _)| field.present && !covered.iter().any(|name| name == key))
        {
            return reject(format!("profile field {key:?} is outside coverage"));
        }
        Ok(())
    }
}

impl ChannelPhotoV1 {
    pub(super) fn normalize(&mut self, subject: &str) -> Checked<()> {
        if self.channel_id != subject {
            return reject("channel photo channel does not match subject");
        }
        self.coverage.normalize(subject)?;
        if self.variants.len() > MAX_PHOTO_VARIANTS {
            return reject("photo variant count exceeds 20");
        }
        for variant in &self.variants {
            variant.validate(&self.coverage.variants)?;
        }
        self.variants.sort_by(|left, right| {
            (
                &left.kind,
                &left.stable_media_id,
                &left.content_fingerprint,
                &left.url,
                left.width,
                left.height,
            )
                .cmp(&(
                    &right.kind,
                    &right.stable_media_id,
                    &right.content_fingerprint,
                    &right.url,
                    right.width,
                    right.height,
                ))
        });
        Ok(())
    }
}

impl PhotoVariantV1 {
    fn validate(&self, covered: &[String]) -> Checked<()> {
        if self.kind != "avatar" && self.kind != "banner" {
            return reject(format!("unsupported photo variant kind {:?}", self.kind));
        }
        if !covered.contains(&self.kind) {
            return reject(format!("photo variant {:?} is outside coverage", self.kind));
        }
        validate_https_url("photo URL", &self.url)?;
        if !(0..=20_000).contains(&self.width) || !(0..=20_000).contains(&self.height) {
            return reject("photo dimensions are outside the accepted range");
        }
        validate_optional_text("stable media id", &self.stable_media_id, 512)?;
        if !self.content_fingerprint.is_empty() && !valid_sha256_hex(&self.content_fingerprint) {
            return reject("photo content fingerprint must be a lowercase sha256");
        }
        Ok(())
    }
}
