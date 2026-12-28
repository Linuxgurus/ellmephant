use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::index::vec;

pub mod admin;
pub mod filing;

pub fn lookup(conn: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT id FROM subject WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?)
}

pub const MAX_SUBJECT_KEY_CHARS: usize = 100;
pub const SUBJECT_KEY_HELP: &str = "pass the subject's key; if new, a short slug like jane-doe";

fn normalise_new_key(raw: &str) -> String {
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

pub fn validate_new_key_with_reason(
    raw: &str,
) -> std::result::Result<String, (&'static str, Error)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err((
            "subject_key_required",
            Error::Invalid(format!("subject_key is required — {SUBJECT_KEY_HELP}")),
        ));
    }
    if raw
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || c == '-'))
    {
        return Err((
            "subject_key_invalid",
            Error::Invalid(format!("subject_key is not a slug: {SUBJECT_KEY_HELP}")),
        ));
    }
    if raw.chars().count() > MAX_SUBJECT_KEY_CHARS {
        return Err((
            "subject_key_too_long",
            Error::Invalid(format!(
                "subject_key is too long: keep it to {MAX_SUBJECT_KEY_CHARS} characters or reuse an existing key — {SUBJECT_KEY_HELP}"
            )),
        ));
    }
    let key = normalise_new_key(raw);
    if key.is_empty() {
        return Err((
            "subject_key_invalid",
            Error::Invalid(format!("subject_key is not a slug: {SUBJECT_KEY_HELP}")),
        ));
    }
    Ok(key)
}

pub fn validate_new_key(raw: &str) -> Result<String> {
    validate_new_key_with_reason(raw).map_err(|(_, err)| err)
}

pub fn mint(conn: &Connection, key: &str) -> Result<i64> {
    let key = key.trim();
    if key.is_empty() {
        return Err(Error::Invalid(
            "a subject needs a non-empty key".to_string(),
        ));
    }
    if let Some(id) = lookup(conn, key)? {
        return Ok(id);
    }
    conn.execute(
        "INSERT OR IGNORE INTO subject (key) VALUES (?1)",
        params![key],
    )?;
    lookup(conn, key)?.ok_or_else(|| Error::Invalid(format!("subject key `{key}` vanished")))
}

pub fn backfill_on_touch(conn: &Connection, memory_id: i64, memory_key: &str) -> Result<i64> {
    let current: Option<i64> = conn.query_row(
        "SELECT subject_id FROM memory WHERE id = ?1",
        params![memory_id],
        |r| r.get(0),
    )?;
    if let Some(id) = current {
        return Ok(id);
    }
    let id = mint(conn, memory_key)?;
    conn.execute(
        "UPDATE memory SET subject_id = ?2 WHERE id = ?1 AND subject_id IS NULL",
        params![memory_id, id],
    )?;
    refresh_embedding(conn, id)?;
    Ok(id)
}

pub fn refresh_embedding(conn: &Connection, subject_id: i64) -> Result<()> {
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM memory
              WHERE subject_id = ?1
                AND (keep_until IS NULL OR keep_until > datetime('now'))",
        )?;
        let rows = stmt.query_map(params![subject_id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut sum: Option<Vec<f32>> = None;
    for id in &ids {
        let Some(vector) = vec::get(conn, *id)? else {
            continue;
        };
        if vector.is_empty() {
            continue;
        }
        match &mut sum {
            None => sum = Some(vector),
            Some(acc) if acc.len() == vector.len() => {
                for (a, b) in acc.iter_mut().zip(vector) {
                    *a += b;
                }
            }
            Some(_) => {}
        }
    }
    let n = ids.len() as i64;
    let norm = sum
        .as_ref()
        .map(|v| v.iter().map(|x| x * x).sum::<f32>().sqrt())
        .unwrap_or(0.0);
    if let Some(mut acc) = sum.filter(|_| norm > 0.0) {
        let mean = 1.0 / ids.len().max(1) as f32;
        for x in &mut acc {
            *x *= mean;
        }
        crate::embed::l2_normalize(&mut acc);
        conn.execute(
            "UPDATE subject SET embedding = ?2, sum_vec = NULL, n = ?3, updated = datetime('now')
              WHERE id = ?1",
            params![subject_id, vec::to_blob(&acc), n],
        )?;
    } else {
        conn.execute(
            "UPDATE subject SET embedding = NULL, sum_vec = NULL, n = ?2, updated = datetime('now')
              WHERE id = ?1",
            params![subject_id, n],
        )?;
    }
    Ok(())
}

pub fn clear_embeddings(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE subject SET embedding = NULL, sum_vec = NULL, n = 0, updated = datetime('now')",
        [],
    )?;
    Ok(())
}

fn require_subject_id(conn: &Connection, id: i64) -> Result<i64> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM subject WHERE id = ?1)",
        params![id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(Error::Invalid(format!("no such subject id: {id}")));
    }
    Ok(id)
}

pub const SEARCH_DEFAULT_LIMIT: usize = 50;
pub const SEARCH_MAX_LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectHit {
    pub id: i64,
    pub key: String,
    pub memory_count: i64,
}

pub fn search(
    conn: &Connection,
    query: Option<&str>,
    prefix: Option<&str>,
    limit: usize,
) -> Result<Vec<SubjectHit>> {
    let query = query.map(str::trim).filter(|s| !s.is_empty());
    let prefix = prefix.map(str::trim).filter(|s| !s.is_empty());
    let limit = limit.clamp(1, SEARCH_MAX_LIMIT) as i64;
    let mut stmt = conn.prepare(
        "SELECT s.id, s.key, COUNT(m.id)
           FROM subject s
           LEFT JOIN memory m
             ON m.subject_id = s.id
            AND (m.keep_until IS NULL OR m.keep_until > datetime('now'))
          WHERE (?1 IS NULL OR instr(lower(s.key), lower(?1)) > 0)
            AND (?2 IS NULL OR substr(lower(s.key), 1, length(?2)) = lower(?2))
          GROUP BY s.id, s.key
          ORDER BY COUNT(m.id) DESC, s.key ASC
          LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![query, prefix, limit], |r| {
        Ok(SubjectHit {
            id: r.get(0)?,
            key: r.get(1)?,
            memory_count: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn legacy_memory(conn: &Connection, key: &str) -> Result<Option<(i64, Option<i64>)>> {
    Ok(conn
        .query_row(
            "SELECT id, subject_id FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn resolve_explicit(conn: &Connection, raw: &str) -> Result<i64> {
    let raw = raw.trim();
    if let Some(id) = lookup(conn, raw)? {
        return Ok(id);
    }
    if let Some((memory_id, subject_id)) = legacy_memory(conn, raw)? {
        return match subject_id {
            Some(id) => Ok(id),
            None => backfill_on_touch(conn, memory_id, raw),
        };
    }
    let normalised = validate_new_key(raw)?;
    if let Some(id) = lookup(conn, &normalised)? {
        return Ok(id);
    }
    if let Some((memory_id, subject_id)) = legacy_memory(conn, &normalised)? {
        return match subject_id {
            Some(id) => Ok(id),
            None => backfill_on_touch(conn, memory_id, &normalised),
        };
    }
    mint(conn, &normalised)
}

fn explicit_target(
    conn: &Connection,
    explicit_key: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<Option<i64>> {
    if let Some(id) = explicit_id {
        return Ok(Some(require_subject_id(conn, id)?));
    }
    let Some(raw) = explicit_key.map(str::trim).filter(|k| !k.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(resolve_explicit(conn, raw)?))
}

pub fn for_create(
    conn: &Connection,
    explicit_key: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<Option<i64>> {
    explicit_target(conn, explicit_key, explicit_id)
}

pub fn for_rewrite(
    conn: &Connection,
    memory_id: i64,
    explicit_key: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<Option<i64>> {
    let current: Option<i64> = conn.query_row(
        "SELECT subject_id FROM memory WHERE id = ?1",
        params![memory_id],
        |r| r.get(0),
    )?;
    let target = explicit_target(conn, explicit_key, explicit_id)?;
    match (current, target) {
        (Some(cur), None) => Ok(Some(cur)),
        (Some(cur), Some(target)) if cur == target => Ok(Some(cur)),
        (Some(_), Some(_)) => Err(Error::Invalid(
            "memory already belongs to a different subject".into(),
        )),
        (None, Some(target)) => {
            conn.execute(
                "UPDATE memory SET subject_id = ?2 WHERE id = ?1 AND subject_id IS NULL",
                params![memory_id, target],
            )?;
            refresh_embedding(conn, target)?;
            Ok(Some(target))
        }
        (None, None) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "CREATE TABLE subject (
                id INTEGER PRIMARY KEY,
                key TEXT NOT NULL UNIQUE,
                embedding BLOB, sum_vec BLOB, n INTEGER,
                created TEXT NOT NULL DEFAULT (datetime('now')),
                updated TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE TABLE memory (
                id INTEGER PRIMARY KEY,
                key TEXT NOT NULL UNIQUE,
                body TEXT NOT NULL DEFAULT '',
                keep_until TEXT,
                subject_id INTEGER REFERENCES subject(id)
             );",
        )
        .expect("schema");
        conn
    }

    #[test]
    fn lookup_is_raw_and_mint_is_idempotent_with_collision_attach() {
        let c = conn();
        assert_eq!(lookup(&c, "Jane-Doe").unwrap(), None);
        let id = mint(&c, "jane-doe").unwrap();
        assert_eq!(mint(&c, "jane-doe").unwrap(), id, "collision attaches");
        assert_eq!(
            lookup(&c, "Jane-Doe").unwrap(),
            None,
            "lookup never normalises"
        );
        assert_eq!(lookup(&c, "jane-doe").unwrap(), Some(id));
    }

    #[test]
    fn new_key_slug_rule_refuses_whitespace_punctuation_long_but_existing_is_raw() {
        let c = conn();
        assert!(validate_new_key("Jane Doe / health").is_err());
        assert!(validate_new_key("jane_doe").is_err());
        assert!(validate_new_key(&"x".repeat(101)).is_err());
        assert_eq!(validate_new_key("  Jane-Doe  ").unwrap(), "jane-doe");
        c.execute(
            "INSERT INTO memory (key, body) VALUES ('Legacy / Key', 'b')",
            [],
        )
        .unwrap();
        let id = for_create(&c, Some("Legacy / Key"), None)
            .unwrap()
            .expect("subject");
        assert_eq!(lookup(&c, "Legacy / Key").unwrap(), Some(id));
    }

    #[test]
    fn backfill_on_touch_is_metadata_only() {
        let c = conn();
        c.execute(
            "INSERT INTO memory (key, body) VALUES ('legacy-row', 'body')",
            [],
        )
        .unwrap();
        let mid = c.last_insert_rowid();
        let id = backfill_on_touch(&c, mid, "legacy-row").unwrap();
        let subject_key: String = c
            .query_row("SELECT key FROM subject WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(subject_key, "legacy-row");
        let body: String = c
            .query_row("SELECT body FROM memory WHERE id = ?1", params![mid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(body, "body");
        assert_eq!(
            backfill_on_touch(&c, mid, "other").unwrap(),
            id,
            "keeps existing subject"
        );
    }

    #[test]
    fn create_resolves_explicit_id_key_legacy_and_default_none() {
        let c = conn();
        let existing = mint(&c, "existing").unwrap();
        assert_eq!(
            for_create(&c, Some("existing"), None).unwrap(),
            Some(existing)
        );
        assert_eq!(
            for_create(&c, Some("new-subject"), None).unwrap(),
            Some(lookup(&c, "new-subject").unwrap().unwrap())
        );

        c.execute(
            "INSERT INTO memory (key, body) VALUES ('legacy-candidate', 'b')",
            [],
        )
        .unwrap();
        let legacy_id = c.last_insert_rowid();
        let attached = for_create(&c, Some("legacy-candidate"), None)
            .unwrap()
            .expect("subject");
        let stored: Option<i64> = c
            .query_row(
                "SELECT subject_id FROM memory WHERE id = ?1",
                params![legacy_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, Some(attached));
        let legacy_subject_key: String = c
            .query_row(
                "SELECT key FROM subject WHERE id = ?1",
                params![attached],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy_subject_key, "legacy-candidate");

        let subjects_before: i64 = c
            .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
            .unwrap();
        assert_eq!(for_create(&c, None, None).unwrap(), None);
        let subjects_after: i64 = c
            .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
            .unwrap();
        assert_eq!(subjects_after, subjects_before);
        assert_eq!(
            for_create(&c, None, Some(existing)).unwrap(),
            Some(existing)
        );
        assert!(for_create(&c, None, Some(999_999)).is_err());
    }

    #[test]
    fn rewrite_preserves_subject_and_honours_explicit_key_only_when_asked() {
        let c = conn();
        let existing = mint(&c, "jane-doe").unwrap();
        c.execute(
            "INSERT INTO memory (key, body) VALUES ('legacy-row', 'body'), ('attached-row', 'body')",
            [],
        )
        .unwrap();
        let legacy_id: i64 = c
            .query_row("SELECT id FROM memory WHERE key = 'legacy-row'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let attached_id: i64 = c
            .query_row(
                "SELECT id FROM memory WHERE key = 'attached-row'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        c.execute(
            "UPDATE memory SET subject_id = ?1 WHERE id = ?2",
            params![existing, attached_id],
        )
        .unwrap();

        assert_eq!(for_rewrite(&c, legacy_id, None, None).unwrap(), None);
        assert_eq!(
            for_rewrite(&c, attached_id, None, None).unwrap(),
            Some(existing)
        );
        assert_eq!(
            for_rewrite(&c, legacy_id, Some("jane-doe"), None).unwrap(),
            Some(existing)
        );
        let stored: Option<i64> = c
            .query_row(
                "SELECT subject_id FROM memory WHERE id = ?1",
                params![legacy_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, Some(existing));
        assert!(for_rewrite(&c, legacy_id, Some("bad key!"), None).is_err());
        assert!(for_rewrite(&c, attached_id, Some("another-subject"), None).is_err());
        assert!(for_rewrite(&c, legacy_id, None, Some(999_999)).is_err());
    }
}
