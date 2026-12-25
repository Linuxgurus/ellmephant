//! Deleting a memory, and the body of that delete for a caller that already holds a transaction.
//!
//! Split out of `write` when retention pushed that file past the 800-line cap in
//! `tests/architecture.rs`. Deleting is not writing: it keeps history for a live row, forgets it for
//! one that had already expired, and has to purge the vector index in one case and drop it in the
//! other — enough of its own law to earn a file.

use rusqlite::{Connection, OptionalExtension, params};

use super::pen_life::log_pen_event;
use super::write::{guard_protected_lease, may_write};
use crate::error::Result;
use crate::index;
use crate::names::{Audience, Key, Pen};
use crate::store::links::Kind;
use crate::store::{encode, pen, version};

pub fn delete(conn: &Connection, key: &Key, acted_by: Option<&Pen>) -> Result<bool> {
    guard_protected_lease(conn, key, acted_by)?;
    delete_impl(conn, key, acted_by, true)
}

pub(in crate::store) fn delete_impl(
    conn: &Connection,
    key: &Key,
    acted_by: Option<&Pen>,
    log: bool,
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let existed = delete_rows(&tx, key, acted_by, log)?;
    tx.commit()?;
    Ok(existed)
}

/// The body of `delete_impl` with the caller's transaction already open. Retirement disposes of
/// every row it owns under ONE commit, and SQLite refuses a `BEGIN` inside a `BEGIN`, so the two
/// callers differ only in who owns the transaction.
pub(in crate::store) fn delete_rows(
    tx: &rusqlite::Transaction<'_>,
    key: &Key,
    acted_by: Option<&Pen>,
    log: bool,
) -> Result<bool> {
    if log {
        may_write(tx, key, acted_by)?;
    }
    encode::forget(tx, &crate::store::links::Kind::Memory.keyslug(key))?;
    let row: Option<(i64, Audience, Option<i64>, Option<String>)> = tx
        .query_row(
            "SELECT id, audience, owner, keep_until FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let existed = row.is_some();
    if let Some((id, audience, owner, keep_until)) = row {
        let now = crate::store::clock::now(tx)?;
        let live = crate::store::clock::live(keep_until.as_deref(), &now);
        if live {
            version::snapshot(tx, Kind::Memory, id, key, None)?;
        } else {
            // The row was already gone to readers and owed no history: deleting it
            // must not manufacture the version the deadline promised not to keep.
            version::erase(tx, Kind::Memory, key)?;
        }
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        if log {
            let actor = match acted_by {
                Some(name) => pen::id(tx, name)?,
                None => None,
            };
            log_pen_event(tx, key, "delete", actor, owner, None, None)?;
        }
        if !live {
            index::vec::purge(tx, id)?;
        } else if audience.is_public() {
            index::vec::delete(tx, id)?;
        } else {
            index::vec::purge(tx, id)?;
        }
    }
    Ok(existed)
}
