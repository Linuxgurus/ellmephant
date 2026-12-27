//! Deleting a memory, and the body of that delete for a caller that already holds a transaction.
//!
//! Split out of `write` when retention pushed that file past the 800-line cap in
//! `tests/architecture.rs`. Deleting is not writing: it keeps history for a live row, forgets it for
//! one that had already expired, and has to purge the vector index in one case and drop it in the
//! other — enough of its own law to earn a file.

use rusqlite::{Connection, OptionalExtension, params};

use super::write::{guard_protected_lease, may_write};
use crate::error::Result;
use crate::index;
use crate::names::{Key, Pen};
use crate::store::links::Kind;
use crate::store::{encode, version};

pub fn delete(conn: &Connection, key: &Key, acted_by: Option<&Pen>) -> Result<bool> {
    guard_protected_lease(conn, key, acted_by)?;
    let tx = conn.unchecked_transaction()?;
    let existed = delete_rows(&tx, key, acted_by)?;
    tx.commit()?;
    Ok(existed)
}

pub(in crate::store) fn delete_rows(
    tx: &rusqlite::Transaction<'_>,
    key: &Key,
    acted_by: Option<&Pen>,
) -> Result<bool> {
    may_write(tx, key, acted_by)?;
    encode::forget(tx, &crate::store::links::Kind::Memory.keyslug(key))?;
    let row: Option<(i64, Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT id, keep_until, subject_id FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let existed = row.is_some();
    if let Some((id, keep_until, subject_id)) = row {
        let now = crate::store::clock::now(tx)?;
        let live = crate::store::clock::live(keep_until.as_deref(), &now);
        if live {
            version::snapshot(tx, Kind::Memory, id, key, None)?;
        } else {
            version::erase(tx, Kind::Memory, key)?;
        }
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        if !live {
            index::vec::purge(tx, id)?;
        } else {
            index::vec::delete(tx, id)?;
        }
        if let Some(subject_id) = subject_id {
            crate::store::subject::refresh_embedding(tx, subject_id)?;
        }
    }
    Ok(existed)
}
