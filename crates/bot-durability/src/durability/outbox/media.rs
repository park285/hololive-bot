use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use hololive_shared::hex::hex;
use hololive_shared::sha256::{Sha256, sha256};
use serde_json::Value;
use sqlitedb::rusqlite::{OptionalExtension as _, params};

use super::{Tx, TxError, sql};

pub(super) fn fingerprint(payload: &str, images: &[Bytes]) -> String {
    if images.is_empty() {
        return hex(&sha256(payload.as_bytes()));
    }
    let mut hash = Sha256::new();
    hash.update(b"iris-reply-media-v1\0");
    for bytes in std::iter::once(payload.as_bytes()).chain(images.iter().map(Bytes::as_ref)) {
        hash.update(&(bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    hex(&hash.finish())
}

pub(super) fn matches_legacy_receipt(payload: &str, images: &[Bytes], recorded: &str) -> bool {
    if images.is_empty() {
        return false;
    }
    let Some(position) = payload
        .find(",\"thread_id\":")
        .or_else(|| payload.find(",\"image_content_type\":"))
        .or_else(|| payload.rfind('}'))
    else {
        return false;
    };
    let (before, after) = payload.split_at(position);
    let mut hash = Sha256::new();
    hash.update(before.as_bytes());
    if images.len() == 1 {
        hash.update(b",\"image\":");
    } else {
        hash.update(b",\"images\":[");
    }
    let mut encoded = [0; 4096];
    for (index, image) in images.iter().enumerate() {
        if index != 0 {
            hash.update(b",");
        }
        hash.update(b"\"");
        for part in image.chunks(3072) {
            let Ok(size) = STANDARD.encode_slice(part, &mut encoded) else {
                return false;
            };
            hash.update(&encoded[..size]);
        }
        hash.update(b"\"");
    }
    if images.len() > 1 {
        hash.update(b"]");
    }
    hash.update(after.as_bytes());
    hex(&hash.finish()) == recorded
}

pub(super) fn to_sql_count(count: usize) -> Result<i64, TxError> {
    i64::try_from(count).map_err(|_| TxError::InvalidReplyMedia)
}
pub(super) fn insert(tx: &Tx<'_>, id: i64, images: &[Bytes]) -> Result<(), TxError> {
    if !images.is_empty() {
        let mut statement = tx.prepare_cached(sql::REPLY_OUTBOX_MEDIA_INSERT)?;
        for (position, image) in images.iter().enumerate() {
            statement.execute(params![id, to_sql_count(position)?, image.as_ref()])?;
        }
    }
    Ok(())
}

pub(super) fn load(tx: &Tx<'_>, id: i64, count: i64) -> Result<Vec<Bytes>, TxError> {
    let mut images = Vec::new();
    if count > 0 {
        let mut statement = tx.prepare_cached(sql::REPLY_OUTBOX_MEDIA_READ)?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, i64>(0)? != to_sql_count(images.len())? {
                return Err(TxError::InvalidReplyMedia);
            }
            let data: Vec<u8> = row.get(1)?;
            if data.is_empty() {
                return Err(TxError::InvalidReplyMedia);
            }
            images.push(Bytes::from(data));
        }
        if to_sql_count(images.len())? != count {
            return Err(TxError::InvalidReplyMedia);
        }
    }
    Ok(images)
}

fn decode(value: &Value) -> Result<Bytes, TxError> {
    let encoded = value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(TxError::InvalidReplyMedia)?;
    STANDARD
        .decode(encoded)
        .map(Bytes::from)
        .map_err(|_| TxError::InvalidReplyMedia)
}

fn legacy_images(payload: &str) -> Result<Vec<Bytes>, TxError> {
    let json: Value = hololive_shared::strictjson::decode(payload.as_bytes())
        .map_err(|_| TxError::InvalidReplyMedia)?;
    match (json["kind"].as_str(), json.get("image"), json.get("images")) {
        (Some("image"), Some(image), None) => Ok(vec![decode(image)?]),
        (Some("images"), None, Some(Value::Array(items))) if !items.is_empty() => {
            items.iter().map(decode).collect()
        }
        _ => Err(TxError::InvalidReplyMedia),
    }
}

pub(in crate::durability) fn migrate(tx: &Tx<'_>) -> Result<(), TxError> {
    while let Some((id, payload, recorded, metadata)) = tx
        .query_row(sql::REPLY_OUTBOX_MEDIA_LEGACY, [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .optional()?
    {
        if hex(&sha256(payload.as_bytes())) != recorded {
            return Err(TxError::InvalidReplyMedia);
        }
        let images = legacy_images(&payload)?;
        insert(tx, id, &images)?;
        let digest = fingerprint(&metadata, &images);
        if tx.execute(
            sql::REPLY_OUTBOX_MEDIA_UPGRADE,
            params![id, metadata, to_sql_count(images.len())?, digest],
        )? != 1
        {
            return Err(TxError::InvalidReplyMedia);
        }
    }
    Ok(())
}
