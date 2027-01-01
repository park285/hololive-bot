use std::collections::HashMap;
use std::sync::Arc;

use hololive_shared::rfc3339::Timestamp;
use hololive_shared::strictjson;
use hololive_store::member::Roster;
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;

use super::metrics::Rows;
use super::{
    error::Error,
    fields::{scheduled_at, video_id},
};
use crate::live::{Stream, nullable};

pub(super) type Decoded = (Result<Vec<Stream>, Error>, Rows);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Talent {
    #[serde(deserialize_with = "nullable")]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    #[serde(deserialize_with = "nullable")]
    datetime: String,
    #[serde(rename = "isLive")]
    _is_live: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    thumbnail: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
    talent: Option<Talent>,
}

struct Mapped {
    stream: Stream,
    provider_title: bool,
    provider_thumbnail: bool,
}

impl Mapped {
    fn merge(&mut self, candidate: Self) {
        if !self.provider_title && candidate.provider_title {
            self.stream.title = candidate.stream.title;
            self.provider_title = true;
        }
        if !self.provider_thumbnail && candidate.provider_thumbnail {
            self.stream.thumbnail = candidate.stream.thumbnail;
            self.provider_thumbnail = true;
        }
    }
}

pub(super) fn video(raw: &str) -> Option<(String, String)> {
    let id = video_id(raw)?;
    let link = format!("https://www.youtube.com/watch?v={id}");
    Some((id, link))
}

pub(super) fn thumbnail(raw: &str, video_id: &str) -> (String, bool) {
    let trimmed = raw.trim();
    let usable = Url::parse(trimmed).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    });
    if usable {
        (trimmed.to_owned(), true)
    } else {
        (
            format!("https://img.youtube.com/vi/{video_id}/maxresdefault.jpg"),
            false,
        )
    }
}

fn row(value: &Value, roster: &Roster) -> Option<Mapped> {
    let talent_shape = value
        .get("talent")
        .is_none_or(|talent| talent.is_object() || talent.is_null());
    if !value.is_object() || !talent_shape {
        return None;
    }
    let item = Item::deserialize(value).ok()?;
    let (id, link) = video(&item.url)?;
    let scheduled = scheduled_at(&item.datetime)?;
    let talent = item.talent.unwrap_or_default();
    let name = [item.name.trim(), talent.name.trim()]
        .into_iter()
        .find(|name| !name.is_empty())?;
    let provider_title = item.title.trim();
    let (thumbnail, provider_thumbnail) = thumbnail(&item.thumbnail, &id);
    Some(Mapped {
        stream: Stream {
            title: if provider_title.is_empty() {
                name
            } else {
                provider_title
            }
            .to_owned(),
            channel_id: roster.resolve(name).unwrap_or_default().to_owned(),
            channel_name: name.to_owned(),
            status: "upcoming".to_owned(),
            start_scheduled: Timestamp::new(scheduled),
            start_actual: None,
            duration: None,
            thumbnail,
            link,
            topic_id: None,
            viewer_count: None,
            channel: None,
            id,
        },
        provider_title: !provider_title.is_empty(),
        provider_thumbnail,
    })
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], Error> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Null => Err(Error::Schema(format!(
            "official schedule field {field} must be an array"
        ))),
        _ => Err(Error::Schema(format!(
            "decode official schedule field {field}"
        ))),
    }
}

fn group(index: usize, value: &Value) -> Result<&[Value], Error> {
    let missing = || Error::Schema(format!("official schedule group {index} missing videoList"));
    let rows = match value {
        Value::Object(fields) => fields.get("videoList").ok_or_else(missing)?,
        Value::Null => return Err(missing()),
        _ => {
            return Err(Error::Schema(format!(
                "decode official schedule group {index}"
            )));
        }
    };
    array(rows, &format!("dateGroupList[{index}].videoList"))
}

fn rows(body: &[u8]) -> Result<Vec<Value>, Error> {
    let root: Value = strictjson::decode(body.trim_ascii())
        .map_err(|error| Error::Decode(Some(Arc::new(error))))?;
    let Value::Object(mut fields) = root else {
        return Err(Error::Schema(
            "official schedule response root must be an object".to_owned(),
        ));
    };
    let groups = fields.remove("dateGroupList").ok_or_else(|| {
        Error::Schema("official schedule response missing dateGroupList".to_owned())
    })?;
    let mut rows = Vec::new();
    for (index, value) in array(&groups, "dateGroupList")?.iter().enumerate() {
        rows.extend_from_slice(group(index, value)?);
    }
    Ok(rows)
}

fn map(rows: &[Value], roster: &Roster, counts: &mut Rows) -> Vec<Stream> {
    let mut mapped: Vec<Mapped> = Vec::with_capacity(rows.len());
    let mut positions: HashMap<String, usize> = HashMap::new();
    for value in rows {
        let Some(candidate) = row(value, roster) else {
            counts.invalid += 1;
            continue;
        };
        if let Some(&position) = positions.get(&candidate.stream.id) {
            mapped[position].merge(candidate);
            counts.duplicate += 1;
            continue;
        }
        if candidate.stream.channel_id.is_empty() {
            counts.unmapped += 1;
        } else {
            counts.valid += 1;
        }
        positions.insert(candidate.stream.id.clone(), mapped.len());
        mapped.push(candidate);
    }
    mapped.into_iter().map(|mapped| mapped.stream).collect()
}

pub(super) fn decode(body: &[u8], roster: &Roster) -> Decoded {
    let mut counts = Rows::default();
    let rows = match rows(body) {
        Ok(rows) => rows,
        Err(error) => return (Err(error), counts),
    };
    let streams = map(&rows, roster, &mut counts);
    if !rows.is_empty() && streams.is_empty() {
        let invalid_rows = usize::try_from(counts.invalid).unwrap_or(usize::MAX);
        return (Err(Error::NoValidRows { invalid_rows }), counts);
    }
    (Ok(streams), counts)
}
