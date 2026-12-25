use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::search::Hit;
use crate::store::audience::Reader;
use crate::store::clock;
pub use crate::store::short_term_vec::ShortTermItem;
use crate::store::short_term_vec::visible;

pub const DEFAULT_LIMIT: usize = 10;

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

pub fn short_term(
    conn: &Connection,
    reader: &Reader,
    query: &str,
    limit: usize,
) -> Result<Vec<ShortTermItem>> {
    let Some(expr) = crate::index::fts::match_expr(query) else {
        return Ok(Vec::new());
    };
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT st.id, st.information, st.about, st.facts, st.tags, st.created, st.expiration, \
                st.status, st.pen, st.audience
           FROM short_term_fts
           JOIN short_term st ON st.id = short_term_fts.rowid
          WHERE short_term_fts MATCH ?1
            AND st.status IN ('pending', 'grouped')
          ORDER BY bm25(short_term_fts), st.id",
    )?;
    let rows = stmt.query_map(rusqlite::params![expr], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, Option<String>>(9)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (
            id,
            information,
            about,
            facts_raw,
            tags_raw,
            created,
            expiration,
            status,
            pen,
            stored_audience,
        ) = row?;
        if !clock::live(expiration.as_deref(), &now) {
            continue;
        }
        if !visible(reader, stored_audience.as_deref(), &pen) {
            continue;
        }
        let facts = crate::store::short_term::parse_facts(&facts_raw, &information);
        let tags = crate::store::short_term::parse_tags(&tags_raw);
        items.push(ShortTermItem {
            id,
            information,
            about,
            facts,
            tags,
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
