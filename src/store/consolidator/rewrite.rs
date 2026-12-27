use std::collections::HashSet;

use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store::record::{self, NewRecord};
use crate::store::{Patch, clock, guard_protected_lease, links, may_write, write};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitPart {
    pub key: Key,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SplitOutcome {
    pub source: Key,
    pub hub: Key,
    pub parts: Vec<Key>,
    pub before_chars: usize,
    pub after_chars: usize,
    pub record_id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebalanceOutcome {
    pub from: Key,
    pub to: Key,
    pub fact: String,
    pub from_chars_before: usize,
    pub from_chars_after: usize,
    pub to_chars_before: usize,
    pub to_chars_after: usize,
    pub record_id: i64,
}

pub(crate) fn sizes(text: &str) -> serde_json::Value {
    serde_json::json!({
        "chars": text.chars().count(),
        "lines": text.lines().filter(|line| !line.trim().is_empty()).count(),
    })
}

pub(crate) fn record_rewrite_decision(
    conn: &Connection,
    summary: &str,
    detail: &serde_json::Value,
    actor: Option<&Pen>,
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
            subject: Some("consolidator"),
            trace_id: None,
            dedupe_key: None,
            actor: actor.map(Pen::as_str),
            promoted_to: None,
            keep_until: None,
        },
        &now,
    )?;
    Ok(id)
}

fn live_row(conn: &Connection, key: &Key) -> Result<Option<crate::store::Memory>> {
    let Some(mem) = crate::store::get(conn, key.as_str())? else {
        return Ok(None);
    };
    let now = clock::now(conn)?;
    if !clock::live(mem.keep_until.as_deref(), &now) {
        return Ok(None);
    }
    Ok(Some(mem))
}

fn join_keys(keys: &[Key]) -> String {
    keys.iter()
        .map(|key| key.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn with_refs(body: &str, refs: &[&str], self_key: &str) -> String {
    let existing: HashSet<String> = links::extract_links(body)
        .into_iter()
        .filter(|(kind, _)| *kind == links::Kind::Memory)
        .map(|(_, key)| key)
        .collect();
    let missing: Vec<String> = refs
        .iter()
        .map(|key| Key::slug(key))
        .filter(|key| key.as_str() != self_key)
        .filter(|key| !existing.contains(key.as_str()))
        .map(|key| format!("[[{key}]]"))
        .collect();
    if missing.is_empty() {
        return body.trim_end().to_string();
    }
    format!("{}\nRelated: {}", body.trim_end(), missing.join(" "))
}

fn hub_body(keys: &[Key], parts: &[SplitPart]) -> String {
    let mut body = String::from("Split into:");
    for (key, part) in keys.iter().zip(parts) {
        body.push_str(&format!("\n- [[{key}]] {}", part.title.trim()));
    }
    body
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn take_fact(body: &str, fact: &str) -> Result<(String, String)> {
    let want = squash(fact);
    if want.is_empty() {
        return Err(Error::Invalid(
            "rebalance needs a non-empty `fact`".to_string(),
        ));
    }
    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    if let Some(index) = lines.iter().position(|line| squash(line) == want) {
        let moved = lines[index].trim().to_string();
        lines.remove(index);
        return Ok((lines.join("\n"), moved));
    }
    for index in 0..lines.len() {
        let squashed = squash(&lines[index]);
        if let Some(at) = squashed.find(&want) {
            let moved = fact.trim().to_string();
            let rest = format!("{}{}", &squashed[..at], &squashed[at + want.len()..]);
            let rest = squash(&rest);
            if rest.is_empty() {
                lines.remove(index);
            } else {
                lines[index] = rest;
            }
            return Ok((lines.join("\n"), moved));
        }
    }
    Err(Error::Invalid(format!(
        "rebalance refused: the fact is not in the source body: {fact:?}"
    )))
}

fn add_fact(body: &str, fact: &str) -> String {
    let want = squash(fact);
    if body.lines().any(|line| squash(line) == want) {
        return body.trim_end().to_string();
    }
    format!("{}\n{}", body.trim_end(), fact.trim())
}

pub fn split(
    conn: &Connection,
    source: &Key,
    parts: Vec<SplitPart>,
    acted_by: Option<&Pen>,
) -> Result<SplitOutcome> {
    let source = Key::slug(source.as_str());
    if parts.is_empty() {
        return Err(Error::Invalid("split needs at least one part".to_string()));
    }
    let mut seen = HashSet::new();
    let keys: Vec<Key> = parts
        .iter()
        .map(|part| Key::slug(part.key.as_str()))
        .collect();
    for (key, part) in keys.iter().zip(&parts) {
        if key == &source {
            return Err(Error::Invalid(format!(
                "split part `{key}` is the source key: the source becomes the hub"
            )));
        }
        if !seen.insert(key.clone()) {
            return Err(Error::Invalid(format!(
                "split names part key `{key}` more than once"
            )));
        }
        if part.title.trim().is_empty() || part.body.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "split part `{key}` needs both a title and a body"
            )));
        }
    }

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let source_mem = live_row(&tx, &source)?.ok_or_else(|| Error::NotFound(source.to_string()))?;
    may_write(&tx, &source, acted_by)?;
    guard_protected_lease(&tx, &source, acted_by)?;
    for key in &keys {
        may_write(&tx, key, acted_by)?;
        guard_protected_lease(&tx, key, acted_by)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory WHERE key = ?1)",
            params![key],
            |r| r.get(0),
        )?;
        if exists {
            return Err(Error::Config(format!(
                "split part `{key}` already exists: split only creates new keys"
            )));
        }
    }

    let hub = hub_body(&keys, &parts);
    let hub_patch = Patch {
        key: Some(source.clone()),
        body: Some(hub.clone()),
        acted_by: acted_by.cloned(),
        version_note: Some(format!("split into {}", join_keys(&keys))),
        ..Default::default()
    };
    write::merge_in_tx(&tx, &hub_patch)?;
    // Hub rewrite preserves/backfills the source subject; parts inherit that subject_id.
    let (source_id, parent_subject_id): (i64, Option<i64>) = tx.query_row(
        "SELECT id, subject_id FROM memory WHERE key = ?1",
        params![source],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let parent_subject_id = Some(match parent_subject_id {
        Some(id) => id,
        None => crate::store::subject::backfill_on_touch(&tx, source_id, source.as_str())?,
    });

    let mut written_parts: Vec<String> = Vec::new();
    let mut after_chars = hub.chars().count();
    for (key, part) in keys.iter().zip(&parts) {
        let mut refs = vec![source.as_str()];
        refs.extend(keys.iter().filter(|other| *other != key).map(Key::as_str));
        let body = with_refs(&part.body, &refs, key.as_str());
        after_chars += body.chars().count();
        let mut patch = Patch {
            key: Some(key.clone()),
            title: Some(part.title.clone()),
            body: Some(body.clone()),
            tags: Some(part.tags.clone().unwrap_or_else(|| source_mem.tags.clone())),
            acted_by: acted_by.cloned(),
            asserted_by: acted_by.cloned(),
            origin: source_mem.origin.clone(),
            version_note: Some(format!("split from {source}")),
            subject_id: parent_subject_id,
            ..Default::default()
        };
        if let Some(stamp) = &source_mem.keep_until {
            patch.keep_until = Some(stamp.clone());
        }
        write::merge_in_tx(&tx, &patch)?;
        written_parts.push(body);
    }

    let parts_chars: usize = written_parts.iter().map(|body| body.chars().count()).sum();
    let parts_lines: usize = written_parts
        .iter()
        .map(|body| body.lines().filter(|l| !l.trim().is_empty()).count())
        .sum();
    let detail = serde_json::json!({
        "action": "split",
        "parts": keys.len(),
        "before": sizes(&source_mem.body),
        "after": {
            "hub": sizes(&hub),
            "parts": {
                "chars": parts_chars,
                "lines": parts_lines,
            },
            "chars": after_chars,
            "lines": hub.lines().filter(|l| !l.trim().is_empty()).count() + parts_lines,
        },
        "before_chars": source_mem.body.chars().count(),
        "after_chars": after_chars,
        "outcome": "ok",
    });
    let record_id = record_rewrite_decision(
        &tx,
        &format!("split into {} part(s)", keys.len()),
        &detail,
        acted_by,
    )?;
    tx.commit()?;
    Ok(SplitOutcome {
        source: source.clone(),
        hub: source,
        parts: keys,
        before_chars: source_mem.body.chars().count(),
        after_chars,
        record_id,
    })
}

pub fn rebalance(
    conn: &Connection,
    from: &Key,
    to: &Key,
    fact: &str,
    acted_by: Option<&Pen>,
) -> Result<RebalanceOutcome> {
    let from = Key::slug(from.as_str());
    let to = Key::slug(to.as_str());
    if from == to {
        return Err(Error::Config(
            "rebalance needs two different keys: from and to".to_string(),
        ));
    }
    if fact.trim().is_empty() {
        return Err(Error::Invalid(
            "rebalance needs a non-empty `fact`".to_string(),
        ));
    }

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    may_write(&tx, &from, acted_by)?;
    may_write(&tx, &to, acted_by)?;
    guard_protected_lease(&tx, &from, acted_by)?;
    guard_protected_lease(&tx, &to, acted_by)?;
    let source = live_row(&tx, &from)?.ok_or_else(|| Error::NotFound(from.to_string()))?;
    let target = live_row(&tx, &to)?.ok_or_else(|| Error::NotFound(to.to_string()))?;
    let (remaining, moved) = take_fact(&source.body, fact)?;
    if remaining.trim().is_empty() {
        return Err(Error::Invalid(format!(
            "rebalance refused: moving the fact would leave `{from}` empty; use memory_merge or \
             memory_delete to retire a row"
        )));
    }
    let target_body = add_fact(&target.body, &moved);

    let from_patch = Patch {
        key: Some(from.clone()),
        body: Some(remaining.clone()),
        acted_by: acted_by.cloned(),
        version_note: Some(format!("rebalance to {to}")),
        ..Default::default()
    };
    write::merge_in_tx(&tx, &from_patch)?;
    let to_patch = Patch {
        key: Some(to.clone()),
        body: Some(target_body.clone()),
        acted_by: acted_by.cloned(),
        version_note: Some(format!("rebalance from {from}")),
        ..Default::default()
    };
    write::merge_in_tx(&tx, &to_patch)?;

    let before_chars = source.body.chars().count() + target.body.chars().count();
    let after_chars = remaining.chars().count() + target_body.chars().count();
    let detail = serde_json::json!({
        "action": "rebalance",
        "before": {
            "from": sizes(&source.body),
            "to": sizes(&target.body),
        },
        "after": {
            "from": sizes(&remaining),
            "to": sizes(&target_body),
        },
        "before_chars": before_chars,
        "after_chars": after_chars,
        "outcome": "ok",
    });
    let record_id = record_rewrite_decision(
        &tx,
        &format!("rebalance: moved {} line(s)", moved.lines().count()),
        &detail,
        acted_by,
    )?;
    tx.commit()?;
    Ok(RebalanceOutcome {
        from,
        to,
        fact: moved,
        from_chars_before: source.body.chars().count(),
        from_chars_after: remaining.chars().count(),
        to_chars_before: target.body.chars().count(),
        to_chars_after: target_body.chars().count(),
        record_id,
    })
}
