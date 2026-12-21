use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::names::Pen;
use crate::store::audience::Reader;
use crate::store::{clock, triage};

pub const MAX_INFORMATION_CHARS: usize = 250;
pub const ENABLED_PENS_KEY: &str = "short_term_enabled_pens";
pub const OVER_CAP_REFUSAL: &str = "too long: remember takes one fact up to 250 characters — split it into facts and send them one at a time";
pub const FLAG_REFUSAL: &str = "remember is not enabled for this pen (short_term_enabled_pens)";

fn enabled_for(conn: &Connection, pen: &Pen) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM config WHERE key = ?1",
            params![ENABLED_PENS_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value.is_some_and(|raw| {
        raw.split(',')
            .map(str::trim)
            .any(|name| name.eq_ignore_ascii_case(pen.as_str()))
    }))
}

fn record_refusal(conn: &Connection, pen: &Pen, size_chars: usize) -> Result<()> {
    conn.execute(
        "INSERT INTO short_term_refusal (pen, size_chars) VALUES (?1, ?2)",
        params![pen.as_str(), size_chars as i64],
    )?;
    Ok(())
}

pub fn remember(
    conn: &Connection,
    information: &str,
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<i64> {
    if !enabled_for(conn, pen)? {
        return Err(Error::Forbidden(FLAG_REFUSAL.into()));
    }
    let size = information.chars().count();
    if information.trim().is_empty() {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(
            "information is required: remember takes one fact up to 250 characters".into(),
        ));
    }
    if size > MAX_INFORMATION_CHARS {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(OVER_CAP_REFUSAL.into()));
    }
    let expiration = match expiration {
        Some(raw) => Some(clock::canonical(conn, raw)?),
        None => None,
    };
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, expiration, status) \
         VALUES (?1, ?2, 'remember', ?3, 'pending')",
        params![information, pen.as_str(), expiration],
    )?;
    Ok(conn.last_insert_rowid())
}

pub const NO_SUCH_TARGET: &str = "no such target";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForgetQueued {
    pub id: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn exact_live_key(conn: &Connection, information: &str) -> Result<Option<String>> {
    let now = clock::now(conn)?;
    let Some(mem) = crate::store::get(conn, information)? else {
        return Ok(None);
    };
    Ok(clock::live(mem.keep_until.as_deref(), &now).then(|| mem.key.to_string()))
}

fn lexical_targets(conn: &Connection, information: &str, pen: &Pen) -> Result<Vec<String>> {
    let reader = Reader::pen(pen).in_tree(conn).with_borrowed(conn);
    let visible = reader.visible_ids(conn)?;
    let hits = crate::index::fts::search(conn, information, 200)?;
    let mut keys = BTreeSet::new();
    for hit in hits {
        if visible.as_ref().is_some_and(|set| !set.contains(&hit.id)) {
            continue;
        }
        if let Some(mem) = crate::store::get_by_id(conn, hit.id)? {
            keys.insert(mem.key.to_string());
        }
    }
    Ok(keys.into_iter().collect())
}

fn resolve_target(conn: &Connection, information: &str, pen: &Pen) -> Result<Option<String>> {
    let trimmed = information.trim();
    if let Some(key) = exact_live_key(conn, trimmed)? {
        return Ok(Some(key));
    }
    let targets = lexical_targets(conn, trimmed, pen)?;
    match targets.len() {
        0 => Ok(None),
        1 => Ok(targets.into_iter().next()),
        _ => Err(Error::Invalid(format!(
            "forget matched multiple memories: {} — name the memory key",
            targets.join(", ")
        ))),
    }
}

fn record_discard(
    conn: &Connection,
    information: &str,
    pen: &Pen,
    reason: &str,
    now: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO short_term_discard (information, pen, kind, created, reason) \
         VALUES (?1, ?2, 'forget', ?3, ?4)",
        params![information, pen.as_str(), now, reason],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn forget(conn: &Connection, information: &str, pen: &Pen) -> Result<ForgetQueued> {
    if information.trim().is_empty() {
        return Err(Error::Invalid(
            "information is required: forget takes a memory key or words naming one".into(),
        ));
    }
    let Some(target_key) = resolve_target(conn, information, pen)? else {
        let now = clock::now(conn)?;
        let id = record_discard(conn, information, pen, NO_SUCH_TARGET, &now)?;
        return Ok(ForgetQueued {
            id,
            status: "discarded".to_string(),
            target_key: None,
            target_hash: None,
            reason: Some(NO_SUCH_TARGET.to_string()),
        });
    };
    crate::store::guard_protected_lease(conn, &target_key, Some(pen))?;
    crate::store::may_write(conn, &target_key, Some(pen))?;
    let mem = crate::store::get(conn, &target_key)?
        .ok_or_else(|| Error::NotFound(format!("no such memory: {target_key}")))?;
    let target_hash = triage::content_hash(&mem);
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, target_key, target_hash, status) \
         VALUES (?1, ?2, 'forget', ?3, ?4, 'pending')",
        params![information, pen.as_str(), target_key, target_hash],
    )?;
    Ok(ForgetQueued {
        id: conn.last_insert_rowid(),
        status: "pending".to_string(),
        target_key: Some(target_key),
        target_hash: Some(target_hash),
        reason: None,
    })
}
