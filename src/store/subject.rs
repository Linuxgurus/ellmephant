//! #491 — subject identity helpers (one shared implementation for every write path).
//!
//! Subject keys are looked up RAW (never normalised) and are immutable once minted. v1 stores no
//! centroid: the reserved embedding/sum_vec/n columns are not touched here.

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

/// Raw exact lookup by `subject.key`. Never normalise on lookup.
pub fn lookup(conn: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT id FROM subject WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?)
}

/// Mint a subject keyed by `key`, or attach to the existing subject if the key collides.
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

/// Backfill-on-touch: a legacy row with `subject_id = null` gets a subject keyed by THAT row's
/// memory key. Metadata only — no body change, no version bump, no `updated` change.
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
    Ok(id)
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

/// Resolve the subject for a NEW memory row.
///
/// - explicit `subject_id`: attach to that existing subject (used by split parts).
/// - explicit `subject_key`: raw subject lookup; else a legacy `memory.key` hit backfills that
///   row on touch (subject keyed by its memory key) and attaches; else mint a new subject keyed
///   by the explicit subject_key.
/// - no explicit value: mint-on-create with the new row's own key (or attach if that key already
///   names a subject — minted-key collision).
pub fn for_create(
    conn: &Connection,
    memory_key: &str,
    explicit_key: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<i64> {
    if let Some(id) = explicit_id {
        return require_subject_id(conn, id);
    }
    if let Some(raw) = explicit_key.map(str::trim).filter(|k| !k.is_empty()) {
        if let Some(id) = lookup(conn, raw)? {
            return Ok(id);
        }
        let legacy: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT id, subject_id FROM memory WHERE key = ?1",
                params![raw],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((memory_id, subject_id)) = legacy {
            if let Some(id) = subject_id {
                return Ok(id);
            }
            return backfill_on_touch(conn, memory_id, raw);
        }
        return mint(conn, raw);
    }
    mint(conn, memory_key)
}

/// Resolve the subject for an EXISTING row being rewritten/appended to: keep its `subject_id`;
/// a legacy null row is backfilled on touch with its own memory key.
pub fn for_rewrite(
    conn: &Connection,
    memory_id: i64,
    memory_key: &str,
    explicit_id: Option<i64>,
) -> Result<i64> {
    let current: Option<i64> = conn.query_row(
        "SELECT subject_id FROM memory WHERE id = ?1",
        params![memory_id],
        |r| r.get(0),
    )?;
    if let Some(id) = current {
        return Ok(id);
    }
    if let Some(id) = explicit_id {
        let id = require_subject_id(conn, id)?;
        conn.execute(
            "UPDATE memory SET subject_id = ?2 WHERE id = ?1 AND subject_id IS NULL",
            params![memory_id, id],
        )?;
        return Ok(id);
    }
    backfill_on_touch(conn, memory_id, memory_key)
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
    fn create_resolves_explicit_id_key_legacy_and_default() {
        let c = conn();
        let existing = mint(&c, "existing").unwrap();
        assert_eq!(
            for_create(&c, "row-a", Some("existing"), None).unwrap(),
            existing
        );
        assert_eq!(
            for_create(&c, "row-b", Some("new-subject"), None).unwrap(),
            { lookup(&c, "new-subject").unwrap().unwrap() }
        );

        c.execute(
            "INSERT INTO memory (key, body) VALUES ('legacy-candidate', 'b')",
            [],
        )
        .unwrap();
        let legacy_id = c.last_insert_rowid();
        let attached = for_create(&c, "row-c", Some("legacy-candidate"), None).unwrap();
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

        let default_id = for_create(&c, "row-d", None, None).unwrap();
        let default_subject_key: String = c
            .query_row(
                "SELECT key FROM subject WHERE id = ?1",
                params![default_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(default_subject_key, "row-d");
        assert_eq!(
            for_create(&c, "row-e", None, Some(existing)).unwrap(),
            existing
        );
        assert!(for_create(&c, "row-f", None, Some(999_999)).is_err());
    }
}
