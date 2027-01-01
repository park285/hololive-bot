use bytes::Bytes;
use hololive_shared::hex::hex;
use hololive_shared::sha256::{Sha256, sha256};
use sqlitedb::rusqlite::params;

use crate::durability::{connection::Tx, error::TxError, sql};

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
