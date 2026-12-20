use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::Audience;
use crate::search::Hit;
use crate::store::audience::{self, Reader};
use crate::store::clock;

pub const DEFAULT_LIMIT: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct ShortTermItem {
    pub id: i64,
    pub information: String,
    pub created: String,
    pub expiration: Option<String>,
    pub status: String,
    pub pen: String,
    pub provisional: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShortTermLeg {
    pub items: Vec<ShortTermItem>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LongTermLeg {
    pub hits: Vec<Hit>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reply {
    pub short_term: ShortTermLeg,
    pub long_term: LongTermLeg,
}

fn visible(reader: &Reader, audience: Option<&str>, pen: &str) -> bool {
    let spec = match audience {
        Some(value) => value.to_string(),
        None => audience::pen(pen),
    };
    Audience::new(&spec).is_ok_and(|audience| reader.sees(&audience))
}

pub fn short_term(
    conn: &Connection,
    reader: &Reader,
    query: &str,
    limit: usize,
) -> Result<Vec<ShortTermItem>> {
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT st.id, st.information, st.created, st.expiration, st.status, st.pen, st.audience
           FROM short_term_fts
           JOIN short_term st ON st.id = short_term_fts.rowid
          WHERE short_term_fts MATCH ?1
            AND st.status IN ('pending', 'grouped')
          ORDER BY bm25(short_term_fts), st.id",
    )?;
    let rows = stmt.query_map(rusqlite::params![query], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (id, information, created, expiration, status, pen, stored_audience) = row?;
        if !clock::live(expiration.as_deref(), &now) {
            continue;
        }
        if !visible(reader, stored_audience.as_deref(), &pen) {
            continue;
        }
        items.push(ShortTermItem {
            id,
            information,
            created,
            expiration,
            status,
            pen,
            provisional: true,
        });
        if items.len() >= limit {
            break;
        }
    }
    Ok(items)
}

pub fn short_term_semantic(
    _conn: &Connection,
    _query: &str,
    _limit: usize,
) -> Result<Vec<ShortTermItem>> {
    Err(Error::Unsupported(
        "semantic short-term search is deferred to #394",
    ))
}
