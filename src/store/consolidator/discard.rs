use rusqlite::{Connection, params};

use crate::error::Result;

use super::Item;

pub(super) fn move_forget_to_discard(
    tx: &Connection,
    item: &Item,
    now: &str,
    reason: &str,
    receipt: Option<&str>,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO short_term_discard
            (information, about, facts, tags, affects, pen, kind, target_key, target_hash,
             audience, expiration, created, discarded_at, reason, group_id, receipt)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            item.information,
            item.about,
            serde_json::to_string(&item.facts).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&item.tags).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&item.affects).unwrap_or_else(|_| "[]".into()),
            item.pen,
            item.kind,
            item.target_key.as_deref(),
            item.target_hash.as_deref(),
            item.audience.as_deref(),
            item.expiration.as_deref(),
            item.created,
            now,
            reason,
            item.group_id.as_deref(),
            receipt,
        ],
    )?;
    let discard_id = tx.last_insert_rowid();
    tx.execute("DELETE FROM short_term WHERE id = ?1", params![item.id])?;
    Ok(discard_id)
}
