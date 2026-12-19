use sqlitedb::rusqlite::{self, Rows};

use super::super::{Tx, sql};

pub(super) fn candidate(tx: &Tx<'_>, now: i64) -> rusqlite::Result<Option<i64>> {
    let mut ordered = tx.prepare_cached(&sql::REPLY_OUTBOX_CLAIM_CANDIDATE)?;
    let mut heads = tx.prepare_cached(&sql::REPLY_OUTBOX_ROOM_HEADS)?;
    first_ready(&mut ordered.query([now])?, &mut heads.query([now])?)
}

pub(in super::super) fn first_ready(
    ordered: &mut Rows<'_>,
    heads: &mut Rows<'_>,
) -> rusqlite::Result<Option<i64>> {
    let mut earliest = None;
    let mut rooms_checked = 0_usize;
    loop {
        let due_rows = (rooms_checked / 4).clamp(16, 128);
        for _ in 0..due_rows {
            let Some(row) = ordered.next()? else {
                return Ok(None);
            };
            if let Some(id) = row.get(0)? {
                return Ok(Some(id));
            }
        }
        let Some(head) = heads.next()? else {
            return Ok(earliest.map(|(_, id)| id));
        };
        rooms_checked += 1;
        if let Some(available_at) = head.get::<_, Option<i64>>(0)? {
            let key = (available_at, head.get::<_, i64>(1)?);
            if earliest.is_none_or(|prior| key < prior) {
                earliest = Some(key);
            }
        }
    }
}
