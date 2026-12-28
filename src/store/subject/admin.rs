use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store::record::{self, NewRecord};
use crate::store::{self, subject};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeOutcome {
    pub into: String,
    pub from: Vec<String>,
    pub subject_id: i64,
    pub subject_created: bool,
    pub memories_moved: usize,
    pub short_term_moved: usize,
    pub subjects_removed: usize,
    pub record_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitOutcome {
    pub from: String,
    pub new_key: String,
    pub subject_id: i64,
    pub memories_moved: usize,
    pub memories_remaining: usize,
    pub record_id: i64,
}

fn existing_subject(conn: &Connection, raw: &str) -> Result<(i64, String)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Error::Invalid("subject key cannot be empty".into()));
    }
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, key FROM subject WHERE key = ?1",
            params![raw],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.ok_or_else(|| Error::NotFound(format!("no such subject: {raw}")))
}

fn ensure_key_not_memory(conn: &Connection, key: &str) -> Result<()> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory WHERE key = ?1)",
        params![key],
        |r| r.get(0),
    )?;
    if exists {
        return Err(Error::Invalid(format!(
            "subject key `{key}` is an existing memory key: a subject is an identity, not a memory key"
        )));
    }
    Ok(())
}

fn resolve_or_create(conn: &Connection, raw: &str) -> Result<(i64, String, bool)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Error::Invalid("subject key cannot be empty".into()));
    }
    if let Some((id, key)) = conn
        .query_row(
            "SELECT id, key FROM subject WHERE key = ?1",
            params![raw],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    {
        return Ok((id, key, false));
    }
    let key = subject::validate_new_key(raw)?;
    if let Some((id, existing)) = conn
        .query_row(
            "SELECT id, key FROM subject WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    {
        return Ok((id, existing, false));
    }
    ensure_key_not_memory(conn, &key)?;
    let id = subject::mint(conn, &key)?;
    Ok((id, key, true))
}

fn create_new_subject(conn: &Connection, raw: &str) -> Result<(i64, String)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Error::Invalid("new_key cannot be empty".into()));
    }
    let key = subject::validate_new_key(raw)?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM subject WHERE key = ?1)",
        params![key],
        |r| r.get(0),
    )?;
    if exists {
        return Err(Error::Invalid(format!(
            "subject `{key}` already exists: subject_split creates a new subject; use subject_merge to join subjects"
        )));
    }
    ensure_key_not_memory(conn, &key)?;
    let id = subject::mint(conn, &key)?;
    Ok((id, key))
}

fn record_decision(
    conn: &Connection,
    action: &str,
    summary: &str,
    detail: &serde_json::Value,
    acted_by: Option<&Pen>,
) -> Result<i64> {
    let now = record::now(conn)?;
    let detail = detail.to_string();
    let (id, _) = record::append(
        conn,
        &NewRecord {
            source: "consolidator",
            kind: "run",
            level: Some("info"),
            status: Some("ok"),
            summary,
            detail: Some(&detail),
            payload: None,
            subject: Some(action),
            trace_id: None,
            dedupe_key: None,
            actor: acted_by.map(Pen::as_str),
            promoted_to: None,
            keep_until: None,
        },
        &now,
    )?;
    Ok(id)
}

fn refresh(conn: &Connection, subject_id: i64) -> Result<()> {
    subject::refresh_embedding(conn, subject_id)
}

pub fn merge(
    conn: &Connection,
    from: &[String],
    into: &str,
    acted_by: Option<&Pen>,
) -> Result<MergeOutcome> {
    if from.is_empty() {
        return Err(Error::Invalid(
            "subject_merge needs at least one source subject in `from`".into(),
        ));
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    store::may_write(&tx, "", acted_by)?;
    let (into_id, into_key, subject_created) = resolve_or_create(&tx, into)?;
    let mut seen = HashSet::new();
    let mut sources: Vec<(i64, String)> = Vec::new();
    for raw in from {
        let (id, key) = existing_subject(&tx, raw)?;
        if id == into_id {
            return Err(Error::Invalid(format!(
                "subject `{into_key}` cannot be merged into itself"
            )));
        }
        if seen.insert(id) {
            sources.push((id, key));
        }
    }
    let mut memories_moved = 0usize;
    let mut short_term_moved = 0usize;
    for (id, old_key) in &sources {
        let keys: Vec<String> = {
            let mut stmt = tx.prepare("SELECT key FROM memory WHERE subject_id = ?1")?;
            let rows = stmt.query_map(params![id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for key in &keys {
            store::guard_protected_lease(&tx, key, acted_by)?;
        }
        memories_moved += tx.execute(
            "UPDATE memory SET subject_id = ?1 WHERE subject_id = ?2",
            params![into_id, id],
        )?;
        short_term_moved += tx.execute(
            "UPDATE short_term SET subject_id = ?1, subject_key = ?2
              WHERE subject_id = ?3 OR (subject_id IS NULL AND lower(subject_key) = lower(?4))",
            params![into_id, into_key, id, old_key],
        )?;
        tx.execute("DELETE FROM subject WHERE id = ?1", params![id])?;
    }
    refresh(&tx, into_id)?;
    let from_keys: Vec<String> = sources.iter().map(|(_, key)| key.clone()).collect();
    let detail = serde_json::json!({
        "action": "subject_merge",
        "from": from_keys,
        "into": into_key,
        "subjects_removed": sources.len(),
        "memories_moved": memories_moved,
        "short_term_moved": short_term_moved,
        "subject_created": subject_created,
        "outcome": "ok",
    });
    let summary = format!(
        "subject merge -> {into_key} ({} subject(s), {memories_moved} memories)",
        sources.len()
    );
    let record_id = record_decision(&tx, "subject_merge", &summary, &detail, acted_by)?;
    tx.commit()?;
    Ok(MergeOutcome {
        into: into_key,
        from: from_keys,
        subject_id: into_id,
        subject_created,
        memories_moved,
        short_term_moved,
        subjects_removed: sources.len(),
        record_id,
    })
}

pub fn split(
    conn: &Connection,
    key: &str,
    new_key: &str,
    keys: &[Key],
    acted_by: Option<&Pen>,
) -> Result<SplitOutcome> {
    if keys.is_empty() {
        return Err(Error::Invalid(
            "subject_split needs at least one memory key to move".into(),
        ));
    }
    let mut seen = HashSet::new();
    for memory_key in keys {
        if !seen.insert(memory_key.as_str()) {
            return Err(Error::Invalid(format!(
                "subject_split names memory key `{memory_key}` more than once"
            )));
        }
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    store::may_write(&tx, "", acted_by)?;
    let (source_id, source_key) = existing_subject(&tx, key)?;
    let (target_id, target_key) = create_new_subject(&tx, new_key)?;
    for memory_key in keys {
        let row: Option<Option<i64>> = tx
            .query_row(
                "SELECT subject_id FROM memory WHERE key = ?1",
                params![memory_key.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            None => return Err(Error::NotFound(memory_key.to_string())),
            Some(Some(id)) if id == source_id => {}
            Some(_) => {
                return Err(Error::Invalid(format!(
                    "memory `{memory_key}` is not in subject `{source_key}`"
                )));
            }
        }
        store::guard_protected_lease(&tx, memory_key.as_str(), acted_by)?;
    }
    let total: i64 = tx.query_row(
        "SELECT COUNT(*) FROM memory WHERE subject_id = ?1",
        params![source_id],
        |r| r.get(0),
    )?;
    if total == 0 || total as usize == keys.len() {
        return Err(Error::Invalid(format!(
            "subject_split would leave subject `{source_key}` empty; use subject_merge into `{target_key}` to retarget every memory"
        )));
    }
    let mut memories_moved = 0usize;
    for memory_key in keys {
        memories_moved += tx.execute(
            "UPDATE memory SET subject_id = ?1 WHERE key = ?2 AND subject_id = ?3",
            params![target_id, memory_key.as_str(), source_id],
        )?;
    }
    refresh(&tx, source_id)?;
    refresh(&tx, target_id)?;
    let memories_remaining = total as usize - memories_moved;
    let detail = serde_json::json!({
        "action": "subject_split",
        "from": source_key,
        "new_key": target_key,
        "memories_moved": memories_moved,
        "memories_remaining": memories_remaining,
        "outcome": "ok",
    });
    let summary = format!("subject split {source_key} -> {target_key} ({memories_moved} memories)");
    let record_id = record_decision(&tx, "subject_split", &summary, &detail, acted_by)?;
    tx.commit()?;
    Ok(SplitOutcome {
        from: source_key,
        new_key: target_key,
        subject_id: target_id,
        memories_moved,
        memories_remaining,
        record_id,
    })
}
