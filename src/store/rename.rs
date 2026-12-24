use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::embed::projection;
use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store::links::{Kind, rewrite_bodies};

#[derive(Debug, Clone, Serialize)]
pub struct RenameOutcome {
    pub key: Key,
    pub bodies: usize,
    pub projects: usize,
    pub edges: usize,
    pub preloads: usize,
    pub versions_retained: i64,
}

fn version_count(conn: &Connection, key: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM memory_version WHERE type = 'memory' AND key = ?1",
        params![key],
        |r| r.get(0),
    )?)
}

pub fn rename(conn: &Connection, old: &Key, new: &Key) -> Result<RenameOutcome> {
    rename_inner(conn, old, new, None)
}

/// The authorised door: same write authority as `memory_delete` (you cannot rename what you could
/// not remove) plus the protected-lease guard, all inside the rename transaction.
pub fn rename_by(conn: &Connection, proven: &Pen, old: &Key, new: &Key) -> Result<RenameOutcome> {
    if old != new {
        crate::store::may_write(conn, old, Some(proven))?;
        crate::store::guard_protected_lease(conn, old, Some(proven))?;
    }
    rename_inner(conn, old, new, Some(proven))
}

fn rename_inner(
    conn: &Connection,
    old: &Key,
    new: &Key,
    actor: Option<&Pen>,
) -> Result<RenameOutcome> {
    let old = Key::slug(old.as_str());
    let new = Key::slug(new.as_str());
    if old == new {
        return Ok(RenameOutcome {
            key: new,
            bodies: 0,
            projects: 0,
            edges: 0,
            preloads: 0,
            versions_retained: version_count(conn, &old)?,
        });
    }

    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, title, body FROM memory WHERE key = ?1",
            params![old],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, title, body)) = row else {
        return Err(Error::NotFound(old.to_string()));
    };
    let taken: Option<i64> = conn
        .query_row("SELECT id FROM memory WHERE key = ?1", params![new], |r| {
            r.get(0)
        })
        .optional()?;
    if taken.is_some() {
        return Err(Error::Config(format!("key {new:?} already exists")));
    }

    let doc_text = projection::embed_document(&new, &title, &body);

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let versions_retained = version_count(&tx, &old)?;
    tx.execute(
        "UPDATE memory
            SET key = ?2, updated = datetime('now'), edited_by = COALESCE(?3, edited_by)
          WHERE id = ?1",
        params![id, new, actor],
    )?;
    let bodies = rewrite_bodies(&tx, &old, &new, None, &format!("rename {old} -> {new}"))?;
    let projects = crate::store::project::rewrite_states(&tx, &old, &new)?;
    tx.execute(
        "UPDATE OR REPLACE project_link SET to_key = ?2
          WHERE to_key = ?1 AND to_type = 'memory'",
        params![old, new],
    )?;
    let edges = tx.execute(
        "UPDATE OR REPLACE memory_link SET to_key = ?2
          WHERE to_key = ?1 AND to_type = 'memory'",
        params![old, new],
    )?;
    let preloads = crate::store::project::repoint_preload(&tx, &old, &new)?;
    crate::store::encode::enqueue(
        &tx,
        &Kind::Memory.keyslug(&new),
        &doc_text,
        crate::store::encode::PRIORITY_LIVE,
    )?;
    tx.commit()?;

    Ok(RenameOutcome {
        key: new,
        bodies,
        projects,
        edges,
        preloads,
        versions_retained,
    })
}
