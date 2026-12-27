//! `keep_until`: the sweep reclaims what the read filter already hides.
//!
//! The promise is the filter in `store::scope` (`LIVE`). This module only reclaims
//! space, on a timer and from `ellmephant expire`. One transaction per row:
//! erase every version, delete the row (the FTS trigger follows), purge the
//! vector — never `index::vec::delete`, which writes the tombstone a forgotten
//! memory must not have — and forget the queue row. There is no audit row: a
//! row naming the key would be the tombstone by another name.

use rusqlite::{Connection, params};

use crate::error::Result;
use crate::store::links::Kind;

/// Rows physically present whose deadline has passed: the sweep is behind.
pub fn expired_unswept(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM memory
          WHERE keep_until IS NOT NULL AND keep_until <= datetime('now')",
        [],
        |r| r.get(0),
    )?)
}

/// Purge every expired row. Returns how many went — the only trace kept.
pub fn sweep(conn: &Connection) -> Result<usize> {
    let rows: Vec<(i64, String, Option<i64>)> = {
        let mut stmt = conn.prepare(
            "SELECT id, key, subject_id FROM memory
              WHERE keep_until IS NOT NULL AND keep_until <= datetime('now')
              ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut removed = 0;
    for (id, key, subject_id) in rows {
        let tx = conn.unchecked_transaction()?;
        crate::store::version::erase(&tx, Kind::Memory, &key)?;
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        crate::index::vec::purge(&tx, id)?;
        crate::store::encode::forget(&tx, &Kind::Memory.keyslug(&key))?;
        if let Some(subject_id) = subject_id {
            crate::store::subject::refresh_embedding(&tx, subject_id)?;
        }
        tx.commit()?;
        removed += 1;
    }
    Ok(removed)
}
