use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::clock;

pub const MAX_INFORMATION_CHARS: usize = 250;
pub const MAX_FACTS: usize = 20;
pub const MAX_AFFECTS: usize = 16;
pub const MAX_TAGS: usize = 8;
pub const MAX_TAG_CHARS: usize = 64;
pub const OVER_CAP_REFUSAL: &str = "too long: learn takes facts up to 250 characters each — split the long fact and send the facts one at a time";

pub(crate) fn normalise_subject_key(raw: &str) -> String {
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

fn encode_list(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string())
}

fn record_refusal(
    conn: &Connection,
    pen: &Pen,
    about: &str,
    facts: &[String],
    size_chars: usize,
    reason: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM short_term_refusal WHERE keep_until <= datetime('now')",
        [],
    )?;
    conn.execute(
        "INSERT INTO short_term_refusal (pen, about, facts, size_chars, reason) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            pen.as_str(),
            about,
            encode_list(facts),
            size_chars as i64,
            reason
        ],
    )?;
    Ok(())
}

pub(crate) fn parse_facts(raw: &str, information: &str) -> Vec<String> {
    let parsed: Vec<String> = serde_json::from_str(raw).unwrap_or_default();
    if parsed.is_empty() && !information.is_empty() {
        vec![information.to_string()]
    } else {
        parsed
    }
}

pub(crate) fn parse_tags(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub(crate) fn parse_affects(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn exact_subject_lookup(conn: &Connection, key: &str) -> Result<(Option<i64>, bool)> {
    // Returns (subject_id, was_known_key). Known key = subject.key hit, or memory.key hit
    // (legacy row: attach its subject_id if any, else null -> backfill-on-touch at filing).
    let subject: Option<i64> = conn
        .query_row("SELECT id FROM subject WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(id) = subject {
        return Ok((Some(id), true));
    }
    let mem: Option<Option<i64>> = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(subject_id) = mem {
        return Ok((subject_id, true));
    }
    Ok((None, false))
}

pub fn learn(
    conn: &Connection,
    subject_key: &str,
    facts: &[String],
    tags: &[String],
    affects: &[String],
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<Vec<i64>> {
    let size = facts.iter().map(|f| f.chars().count()).max().unwrap_or(0);
    let mut clean_facts: Vec<String> = facts.iter().map(|f| f.trim().to_string()).collect();
    let raw_key = subject_key.trim();
    if raw_key.is_empty() {
        record_refusal(conn, pen, raw_key, facts, size, "subject_key_required")?;
        return Err(Error::Invalid(format!(
            "subject_key is required: learn takes the key of the subject the facts are about — {}",
            crate::store::subject::SUBJECT_KEY_HELP
        )));
    }
    // Raw-string exact lookup first: reuse of an existing key is always accepted,
    // never refused by the shape/length cap.
    let (mut resolved_subject_id, known_key) = exact_subject_lookup(conn, raw_key)?;
    let mut key = raw_key.to_string();
    if !known_key {
        // One shared rule with #491's subject helpers (no drift between learn and upsert).
        key = match crate::store::subject::validate_new_key_with_reason(raw_key) {
            Ok(key) => key,
            Err((reason, err)) => {
                record_refusal(conn, pen, raw_key, facts, size, reason)?;
                return Err(err);
            }
        };
        let (id, _) = exact_subject_lookup(conn, &key)?;
        resolved_subject_id = id;
    }
    clean_facts.retain(|f| !f.is_empty());
    if clean_facts.is_empty() {
        record_refusal(conn, pen, raw_key, facts, size, "facts_required")?;
        return Err(Error::Invalid(
            "facts are required: learn takes one or more facts".into(),
        ));
    }
    if clean_facts.len() > MAX_FACTS {
        record_refusal(conn, pen, raw_key, facts, size, "too_many_facts")?;
        return Err(Error::Invalid(format!(
            "too many facts: learn takes at most {MAX_FACTS} facts at a time"
        )));
    }
    if let Some(longest) = clean_facts
        .iter()
        .map(|f| f.chars().count())
        .max()
        .filter(|n| *n > MAX_INFORMATION_CHARS)
    {
        record_refusal(conn, pen, raw_key, facts, longest, "over_cap")?;
        return Err(Error::Invalid(OVER_CAP_REFUSAL.into()));
    }
    let mut clean_tags: Vec<String> = Vec::new();
    for tag in tags {
        let Some(norm) = crate::store::tags::normalize(tag) else {
            return Err(Error::Invalid("tags must be non-empty".into()));
        };
        if norm.chars().count() > MAX_TAG_CHARS {
            return Err(Error::Invalid(format!(
                "tag is too long: keep each tag to {MAX_TAG_CHARS} characters"
            )));
        }
        if !clean_tags.contains(&norm) {
            clean_tags.push(norm);
        }
    }
    if clean_tags.len() > MAX_TAGS {
        return Err(Error::Invalid(format!(
            "too many tags: learn takes at most {MAX_TAGS} tags"
        )));
    }
    let mut clean_affects: Vec<String> = Vec::new();
    for raw in affects {
        let key = crate::names::Key::new(raw)?;
        let key = key.as_str().to_string();
        if !clean_affects.contains(&key) {
            clean_affects.push(key);
        }
    }
    if clean_affects.len() > MAX_AFFECTS {
        return Err(Error::Invalid(format!(
            "too many affects: learn takes at most {MAX_AFFECTS} memory keys"
        )));
    }
    let expiration = match expiration {
        Some(raw) => Some(clock::canonical(conn, raw)?),
        None => None,
    };
    let tags_json = encode_list(&clean_tags);
    let affects_json = encode_list(&clean_affects);
    let mut ids = Vec::with_capacity(clean_facts.len());
    {
        let tx = conn.unchecked_transaction()?;
        for fact in &clean_facts {
            let information = format!("{key}\n{fact}");
            let facts_json = encode_list(std::slice::from_ref(fact));
            tx.execute(
                "INSERT INTO short_term \
                   (information, subject_key, subject_id, facts, tags, affects, pen, kind, expiration, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'remember', ?8, 'pending')",
                params![
                    information,
                    key,
                    resolved_subject_id,
                    facts_json,
                    tags_json,
                    affects_json,
                    pen.as_str(),
                    expiration
                ],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.commit()?;
    }
    for fact in &clean_facts {
        if let Err(err) = record_relearning(conn, fact, pen) {
            tracing::warn!(%err, "short-term relearning lookup failed");
        }
    }
    Ok(ids)
}

fn record_relearning(conn: &Connection, information: &str, _pen: &Pen) -> Result<usize> {
    let Some(expr) = index::fts::match_all_expr(information) else {
        return Ok(0);
    };
    let now = clock::now(conn)?;
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM short_term_discard
              WHERE kind = 'remember'
                AND id IN (
                    SELECT rowid FROM short_term_discard_fts
                     WHERE short_term_discard_fts MATCH ?1
              )",
        )?;
        let rows = stmt.query_map(params![expr], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if ids.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    for id in &ids {
        tx.execute(
            "UPDATE short_term_discard
                SET relearn_count = relearn_count + 1, last_relearned_at = ?1
              WHERE id = ?2",
            params![now, id],
        )?;
        tx.execute(
            "INSERT INTO short_term_relearn (discard_id, at) VALUES (?1, ?2)",
            params![id, now],
        )?;
    }
    tx.commit()?;
    Ok(ids.len())
}

pub use crate::store::short_term_report::{
    DEFAULT_REPORT_DAYS, DEFAULT_SAMPLE_LIMIT, DiscardSample, MAX_REPORT_DAYS, MAX_SAMPLE_LIMIT,
    RefusalSample, Report, ReportCounters, ReportDiscard, ReportLatency, ReportQueue,
    ReportRefusals, ReportWindow, report,
};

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

fn lexical_targets(conn: &Connection, information: &str) -> Result<Vec<String>> {
    let hits = crate::index::fts::search(conn, information, 200)?;
    let mut keys = BTreeSet::new();
    for hit in hits {
        if let Some(mem) = crate::store::get_by_id(conn, hit.id)? {
            keys.insert(mem.key.to_string());
        }
    }
    Ok(keys.into_iter().collect())
}

fn resolve_target(conn: &Connection, information: &str) -> Result<Option<String>> {
    let trimmed = information.trim();
    if let Some(key) = exact_live_key(conn, trimmed)? {
        return Ok(Some(key));
    }
    let targets = lexical_targets(conn, trimmed)?;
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
    let Some(target_key) = resolve_target(conn, information)? else {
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
    let target_hash = crate::store::content_hash(&mem);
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
