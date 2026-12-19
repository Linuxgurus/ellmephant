use rusqlite::{Connection, params};

use crate::error::{Error, Result};
use crate::names::Key;

pub type UsefulSweep = (Vec<(Key, i64)>, Vec<Key>);

pub fn record_visit(conn: &Connection, key: &Key) -> Result<i64> {
    bump(conn, key, "visits")
}

pub fn record_useful(conn: &Connection, key: &Key) -> Result<i64> {
    bump(conn, key, "times_useful")
}

pub fn record_useful_many(conn: &Connection, keys: &[Key]) -> Result<UsefulSweep> {
    let mut upvoted = Vec::new();
    let mut missing = Vec::new();
    for key in keys {
        match bump(conn, key, "times_useful") {
            Ok(total) => upvoted.push((key.clone(), total)),
            Err(Error::NotFound(_)) => missing.push(key.clone()),
            Err(e) => return Err(e),
        }
    }
    Ok((upvoted, missing))
}

fn bump(conn: &Connection, key: &Key, column: &str) -> Result<i64> {
    let updated = conn.execute(
        &format!("UPDATE memory SET {column} = {column} + 1 WHERE key = ?1"),
        params![key],
    )?;
    if updated == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    let total = conn.query_row(
        &format!("SELECT {column} FROM memory WHERE key = ?1"),
        params![key],
        |r| r.get(0),
    )?;
    Ok(total)
}
