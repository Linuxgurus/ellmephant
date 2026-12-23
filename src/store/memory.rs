use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Memory;
use crate::error::Result;
use crate::store::{audience, tags};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unowned {
    pub key: String,
    pub created: String,
    pub asserted_by: String,
    pub why: String,
}

pub fn unowned(conn: &Connection, reader: &audience::Reader, limit: i64) -> Result<Vec<Unowned>> {
    let (pred, binds) = reader.sql();
    let mut stmt = conn.prepare(&format!(
        "SELECT key, created, asserted_by FROM memory
          WHERE owner IS NULL AND {pred}
          ORDER BY created DESC, key
          LIMIT ?{}",
        binds.len() + 1
    ))?;
    let mut all: Vec<String> = binds;
    all.push(limit.to_string());
    let rows = stmt.query_map(rusqlite::params_from_iter(all.iter()), |r| {
        let asserted_by: Option<String> = r.get(2)?;
        let asserted_by = asserted_by.unwrap_or_default();
        let why = if asserted_by.trim().is_empty()
            || asserted_by.eq_ignore_ascii_case(crate::identity::ANONYMOUS)
        {
            "unrecorded"
        } else {
            "lost-owner"
        };
        Ok(Unowned {
            key: r.get(0)?,
            created: r.get(1)?,
            asserted_by,
            why: why.to_string(),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn content_hash(mem: &Memory) -> String {
    let mut hasher = Sha256::new();
    hasher.update(mem.title.as_bytes());
    hasher.update(mem.body.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn get(conn: &Connection, key: &str) -> Result<Option<Memory>> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM memory WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?;
    match id {
        Some(id) => get_by_id(conn, id),
        None => Ok(None),
    }
}

const MEMORY_COLUMNS: &str = "id, key, title, body, tags, source, created, updated, \
     visits, times_useful, \
     (SELECT COALESCE(MAX(n), 0) + 1 FROM memory_version \
       WHERE type = 'memory' AND key = memory.key) AS version, \
     asserted_by, origin, audience, edited_by, \
     (SELECT name FROM pen WHERE pen.id = memory.owner) AS owner, \
     keep_until, from_record";

fn row_to_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    let tags: String = r.get(4)?;
    Ok(Memory {
        id: Some(r.get(0)?),
        key: r.get(1)?,
        title: r.get(2)?,
        body: r.get(3)?,
        tags: tags::decode(&tags),
        source: r.get(5)?,
        created: r.get(6)?,
        updated: r.get(7)?,
        visits: r.get(8)?,
        times_useful: r.get(9)?,
        version: Some(r.get(10)?),
        asserted_by: r.get(11)?,
        origin: r.get(12)?,
        audience: r.get(13)?,
        edited_by: r.get(14)?,
        owner: r.get(15)?,
        keep_until: r.get(16)?,
        from_record: r.get(17)?,
    })
}

pub fn get_by_id(conn: &Connection, id: i64) -> Result<Option<Memory>> {
    Ok(conn
        .query_row(
            &format!("SELECT {MEMORY_COLUMNS} FROM memory WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .optional()?)
}

pub fn all(conn: &Connection) -> Result<Vec<Memory>> {
    let mut stmt = conn.prepare(&format!("SELECT {MEMORY_COLUMNS} FROM memory ORDER BY key"))?;
    Ok(stmt
        .query_map([], row_to_memory)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn keys(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT key FROM memory ORDER BY key")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn summaries(conn: &Connection) -> Result<Vec<Summary>> {
    let mut stmt = conn.prepare("SELECT key, title, tags FROM memory ORDER BY key")?;
    let rows = stmt.query_map([], |r| {
        let tags: String = r.get(2)?;
        Ok(Summary {
            key: r.get(0)?,
            title: r.get(1)?,
            tags: tags::decode(&tags),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
