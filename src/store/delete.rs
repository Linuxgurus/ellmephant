//! Deleting a memory, and the body of that delete for a caller that already holds a transaction.
//!
//! Split out of `write` when retention pushed that file past the 800-line cap in
//! `tests/architecture.rs`. Deleting is not writing: it keeps history for a live row, forgets it for
//! one that had already expired, and has to purge the vector index in one case and drop it in the
//! other — enough of its own law to earn a file.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::pen_life::log_pen_event;
use super::write::{guard_protected_lease, may_write};
use crate::error::{Error, Result};
use crate::index;
use crate::names::{Audience, Key, Pen};
use crate::store::audience::Reader;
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

pub const NO_SUCH_TARGET: &str = "no such target";

fn exact_live_key(conn: &Connection, information: &str) -> Result<Option<String>> {
    let now = crate::store::clock::now(conn)?;
    let Some(mem) = crate::store::get(conn, information)? else {
        return Ok(None);
    };
    Ok(crate::store::clock::live(mem.keep_until.as_deref(), &now).then(|| mem.key.to_string()))
}

fn lexical_targets(conn: &Connection, information: &str, pen: &Pen) -> Result<Vec<String>> {
    // No borrowed reach: #452 removes it; the resolver sees what the caller can read itself.
    let reader = Reader::pen(pen).in_tree(conn);
    let visible = reader.visible_ids(conn)?;
    let hits = crate::index::fts::search(conn, information, 200)?;
    let now = crate::store::clock::now(conn)?;
    let mut keys = BTreeSet::new();
    for hit in hits {
        if visible.as_ref().is_some_and(|set| !set.contains(&hit.id)) {
            continue;
        }
        if let Some(mem) = crate::store::get_by_id(conn, hit.id)? {
            if crate::store::clock::live(mem.keep_until.as_deref(), &now) {
                keys.insert(mem.key.to_string());
            }
        }
    }
    Ok(keys.into_iter().collect())
}

pub fn resolve_forget(conn: &Connection, information: &str, pen: &Pen) -> Result<Key> {
    let trimmed = information.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid(
            "information is required: forget takes a memory key or words naming one".into(),
        ));
    }
    if let Some(key) = exact_live_key(conn, trimmed)? {
        return Key::new(&key);
    }
    let targets = lexical_targets(conn, trimmed, pen)?;
    match targets.len() {
        0 => Err(Error::NotFound(NO_SUCH_TARGET.to_string())),
        1 => Key::new(&targets[0]),
        _ => Err(Error::Invalid(format!(
            "forget matched multiple memories: {} — name the memory key",
            targets.join(", ")
        ))),
    }
}
