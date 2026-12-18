//! `memory_triage` — an append-only ledger of READ verdicts about a pair of memories.
//!
//! A verdict is an OCCURRENCE, not a flag on a row: a named pen read two exact texts at a time
//! and concluded `leave | merge | split | delete`. It is keyed on the hashes of BOTH texts it
//! judged, so editing either memory invalidates the verdict without anyone sweeping it — a flag
//! cannot outlive the text it judged (#254).
//!
//! It never executes a fix, and it has no bulk-apply surface: a verdict is not approval to act.
//! ★ A rename rewrites the pair's address (`rename_key`) without changing the text hashes, so a
//! verdict survives a rename and stays addressable under the new key.

use rusqlite::{Connection, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store::audience::Reader;
use crate::store::visibility::{AudienceResolver, AudienceRow};
use crate::store::{Memory, clock};

pub const SCOPE: &str = "visible";
pub const SCOPE_NOTE: &str = "Pairs are listed only while both memories are visible to the \
caller's Reader; `stale` is recomputed from the current title+body hashes on every call.";
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const MAX_NOTE_CHARS: usize = 4_000;

pub const VERDICTS: [&str; 4] = ["leave", "merge", "split", "delete"];

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub id: i64,
    pub at: String,
    pub keys: [String; 2],
    pub hashes: [String; 2],
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The PROVEN pen from the connection, never a caller-supplied `by`.
    pub asserted_by: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListRow {
    pub id: i64,
    pub at: String,
    pub keys: [String; 2],
    pub hashes: [String; 2],
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub asserted_by: String,
    /// Either recorded hash no longer matches the current text (or the pair is no longer visible).
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct List {
    pub scope: &'static str,
    pub scope_note: &'static str,
    pub stale_filter: Option<bool>,
    pub total: usize,
    pub returned: usize,
    pub limit: usize,
    pub rows: Vec<ListRow>,
}

/// SHA-256 of `title + body` exactly as stored: either changing invalidates the verdict.
pub fn content_hash(mem: &Memory) -> String {
    let mut hasher = Sha256::new();
    hasher.update(mem.title.as_bytes());
    hasher.update(mem.body.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn visible_memory(conn: &Connection, reader: &Reader, key: &str) -> Result<Option<Memory>> {
    let Some(mem) = crate::store::get(conn, key)? else {
        return Ok(None);
    };
    let now = clock::now(conn)?;
    let row = AudienceRow {
        audience: mem.audience.clone(),
        keep_until: mem.keep_until.clone(),
    };
    if AudienceResolver::new(reader).sees(&row, &now) {
        Ok(Some(mem))
    } else {
        Ok(None)
    }
}

fn normalize_pair(keys: &[String]) -> Result<[String; 2]> {
    if keys.len() != 2 {
        return Err(Error::Invalid(format!(
            "`keys` must name exactly two memories (got {})",
            keys.len()
        )));
    }
    let a = Key::new(&keys[0])?.as_str().to_string();
    let b = Key::new(&keys[1])?.as_str().to_string();
    if a == b {
        return Err(Error::Invalid(
            "a pair needs two different memory keys".into(),
        ));
    }
    Ok(if a < b { [a, b] } else { [b, a] })
}

fn normalize_verdict(raw: &str) -> Result<String> {
    let verdict = raw.trim().to_ascii_lowercase();
    if VERDICTS.contains(&verdict.as_str()) {
        Ok(verdict)
    } else {
        Err(Error::Invalid(format!(
            "verdict must be one of: {}",
            VERDICTS.join(", ")
        )))
    }
}

fn normalize_note(note: Option<&str>) -> Result<Option<String>> {
    let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(Error::Invalid(format!(
            "`note` is {} chars; the cap is {MAX_NOTE_CHARS}",
            note.chars().count()
        )));
    }
    Ok(Some(note.to_string()))
}

/// Append one READ verdict for the pair. Both memories must exist and be visible to the proven
/// caller; the pair is normalized into sorted key order so `(a,b)` and `(b,a)` share one ledger.
pub fn record(
    conn: &Connection,
    reader: &Reader,
    proven: &Pen,
    keys: &[String],
    verdict: &str,
    note: Option<&str>,
) -> Result<Verdict> {
    let [key_a, key_b] = normalize_pair(keys)?;
    let verdict = normalize_verdict(verdict)?;
    let note = normalize_note(note)?;

    let left =
        visible_memory(conn, reader, &key_a)?.ok_or_else(|| Error::NotFound(key_a.clone()))?;
    let right =
        visible_memory(conn, reader, &key_b)?.ok_or_else(|| Error::NotFound(key_b.clone()))?;
    let hashes = [content_hash(&left), content_hash(&right)];

    conn.execute(
        "INSERT INTO memory_triage (key_a, key_b, hash_a, hash_b, verdict, note, asserted_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            key_a,
            key_b,
            hashes[0],
            hashes[1],
            verdict,
            note,
            proven.as_str()
        ],
    )?;
    let id = conn.last_insert_rowid();
    let at: String = conn.query_row(
        "SELECT at FROM memory_triage WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    Ok(Verdict {
        id,
        at,
        keys: [key_a, key_b],
        hashes,
        verdict,
        note,
        asserted_by: proven.as_str().to_string(),
    })
}

/// Rewrite the pair address when a memory key is renamed: a verdict is a read of the TEXTS, so its
/// hashes stay valid; only the key changes. Re-normalizes the pair order after the rename.
pub fn rename_key(conn: &Connection, old: &str, new: &str) -> Result<usize> {
    if old == new {
        return Ok(0);
    }
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, key_a, key_b, hash_a, hash_b FROM memory_triage
              WHERE key_a = ?1 OR key_b = ?1",
        )?;
        let mapped = stmt.query_map(params![old], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        mapped.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut changed = 0;
    for (id, key_a, key_b, hash_a, hash_b) in rows {
        let left = if key_a == old { new.to_string() } else { key_a };
        let right = if key_b == old { new.to_string() } else { key_b };
        let (key_a, key_b, hash_a, hash_b) = if left < right {
            (left, right, hash_a, hash_b)
        } else {
            (right, left, hash_b, hash_a)
        };
        conn.execute(
            "UPDATE memory_triage
                SET key_a = ?2, key_b = ?3, hash_a = ?4, hash_b = ?5
              WHERE id = ?1",
            params![id, key_a, key_b, hash_a, hash_b],
        )?;
        changed += 1;
    }
    Ok(changed)
}

/// The latest verdict per normalized pair, newest first. `stale: Some(true)` returns only pairs
/// whose recorded hash no longer matches the current texts; `Some(false)` only fresh verdicts.
/// The ledger is append-only, so an older row stays for the occurrence record.
pub fn list(conn: &Connection, reader: &Reader, stale: Option<bool>, limit: usize) -> Result<List> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut stmt = conn.prepare(
        "SELECT t.id, t.at, t.key_a, t.key_b, t.hash_a, t.hash_b, t.verdict, t.note, t.asserted_by
           FROM memory_triage t
           JOIN (SELECT key_a, key_b, MAX(id) AS latest
                   FROM memory_triage GROUP BY key_a, key_b) m
             ON t.id = m.latest
          ORDER BY t.id DESC",
    )?;
    let stored = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut total = 0usize;
    let mut rows = Vec::new();
    for (id, at, key_a, key_b, hash_a, hash_b, verdict, note, asserted_by) in stored {
        let (Some(left), Some(right)) = (
            visible_memory(conn, reader, &key_a)?,
            visible_memory(conn, reader, &key_b)?,
        ) else {
            continue;
        };
        let is_stale = content_hash(&left) != hash_a || content_hash(&right) != hash_b;
        if let Some(want) = stale
            && want != is_stale
        {
            continue;
        }
        total += 1;
        if rows.len() < limit {
            rows.push(ListRow {
                id,
                at,
                keys: [key_a, key_b],
                hashes: [hash_a, hash_b],
                verdict,
                note,
                asserted_by,
                stale: is_stale,
            });
        }
    }
    let returned = rows.len();
    Ok(List {
        scope: SCOPE,
        scope_note: SCOPE_NOTE,
        stale_filter: stale,
        total,
        returned,
        limit,
        rows,
    })
}
