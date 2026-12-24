use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;
use crate::index;
use crate::names::Pen;
use crate::store::links::Kind;
use crate::store::{encode, version};

use super::normalize_key;

pub fn delete(conn: &Connection, key: &str, _acted_by: Option<&Pen>) -> Result<bool> {
    let key = normalize_key(key);
    let tx = conn.unchecked_transaction()?;
    let rowid: Option<i64> = tx
        .query_row(
            "SELECT rowid FROM project WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(rowid) = rowid else {
        return Ok(false);
    };
    version::snapshot(&tx, Kind::Project, rowid, &key, None)?;
    tx.execute("DELETE FROM project WHERE key = ?1", params![key])?;
    encode::forget(&tx, &Kind::Project.keyslug(&key))?;
    index::vec::purge(&tx, index::vec::project_id(rowid))?;
    tx.commit()?;
    Ok(true)
}
