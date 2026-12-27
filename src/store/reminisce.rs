use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::search::Hit;
use crate::store::clock;
pub use crate::store::short_term_vec::ShortTermItem;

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

pub fn short_term(conn: &Connection, query: &str, limit: usize) -> Result<Vec<ShortTermItem>> {
    let Some(expr) = crate::index::fts::match_expr(query) else {
        return Ok(Vec::new());
    };
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT st.id, st.information, st.subject_key, st.subject_id, st.facts, st.tags, st.created, st.expiration, \
                st.status, st.pen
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
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (
            id,
            information,
            subject_key,
            subject_id,
            facts_raw,
            tags_raw,
            created,
            expiration,
            status,
            pen,
        ) = row?;
        if !clock::live(expiration.as_deref(), &now) {
            continue;
        }
        let facts = crate::store::short_term::parse_facts(&facts_raw, &information);
        let tags = crate::store::short_term::parse_tags(&tags_raw);
        items.push(ShortTermItem {
            id,
            information,
            subject_key,
            subject_id,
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

fn normalise_subject_key(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Provisional short-term section matches pending rows by their own normalised subject_key or by
/// subject_id when set (an unknown key may still return its own queued rows — wanted asymmetry).
pub fn item_matches_subject_key(
    conn: &Connection,
    item: &ShortTermItem,
    raw_key: &str,
) -> Result<bool> {
    let raw = raw_key.trim();
    if raw.is_empty() {
        return Ok(true);
    }
    let norm = normalise_subject_key(raw);
    if normalise_subject_key(&item.subject_key) == norm {
        return Ok(true);
    }
    if let Some(sid) = item.subject_id {
        let matched = crate::store::subject::lookup(conn, raw)?
            .or(crate::store::subject::lookup(conn, &norm)?);
        if matched == Some(sid) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Queryless listing for `memory_search(subject_key=...)`: pending/grouped queue rows matching
/// the provisional subject rule, oldest first.
pub fn pending_for_subject_key(
    conn: &Connection,
    raw_key: &str,
    limit: usize,
) -> Result<Vec<ShortTermItem>> {
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id, information, subject_key, subject_id, facts, tags, created, expiration, \
                status, pen \
           FROM short_term \
          WHERE status IN ('pending', 'grouped') \
            AND (expiration IS NULL OR expiration > ?1) \
          ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![now], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            information,
            subject_key,
            subject_id,
            facts_raw,
            tags_raw,
            created,
            expiration,
            status,
            pen,
        ) = row?;
        let facts = crate::store::short_term::parse_facts(&facts_raw, &information);
        let tags = crate::store::short_term::parse_tags(&tags_raw);
        let item = ShortTermItem {
            id,
            information,
            subject_key,
            subject_id,
            facts,
            tags,
            created,
            expiration,
            status,
            pen,
            provisional: true,
        };
        if item_matches_subject_key(conn, &item, raw_key)? {
            out.push(item);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}
