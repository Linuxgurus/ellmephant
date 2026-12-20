//! #395 — the STORE SIDE of consolidator v1: claim, neighbours, receipt, list.
//!
//! The LLM worker lives in soma/brain (#390 comment 6467 §1). These are queue verbs and
//! state only: no model, no key, no prompt, no schedule. One item at a time — grouping (#396),
//! merge/split (#397) and forget execution (#400) are deliberately not built here.
//!
//! Claim state lives in migration 0054: `claimed_at`, `claimed_by`, `status IN
//! ('pending','grouped','filed')`, `receipt`, `filed_key`, `group_id`, `resolved_at`; the
//! discard table and both FTS indexes already exist. A claim moves the row to `grouped` with
//! the proven caller stamped on it so two claimers can never pick the same row. A grouped row
//! with no `filed_key` whose claim is older than [`CLAIM_HOLD_SECS`] returns to `pending` — the
//! named recovery rule from #390 §2, so a crashed worker does not strand an item.

use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index;
use crate::names::{Audience, Key, Pen};
use crate::search::{self, Query};
use crate::store::audience::{self, Reader};
use crate::store::visibility::AudienceResolver;
use crate::store::{clock, config, pen as pens};

/// How long a `grouped` claim may sit unfiled before it is recovered to `pending`.
/// Named and public so the rule is testable and one number, not a scattered literal.
pub const CLAIM_HOLD_SECS: i64 = 3600;

pub const DEFAULT_NEIGHBOURS: usize = 8;
pub const MAX_NEIGHBOURS: usize = 50;
pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 500;

const COLUMNS: &str = "id, information, pen, kind, target_key, audience, expiration, created, \
                       status, claimed_at, claimed_by, group_id, receipt, filed_key, resolved_at, \
                       encoded_at";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    pub information: String,
    pub pen: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<String>,
    pub created: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filed_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoded_at: Option<String>,
    pub age_s: i64,
}

#[derive(Debug, Clone)]
pub struct ReceiptInput<'a> {
    pub id: i64,
    pub outcome: &'a str,
    pub filed_key: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub receipt: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub item_id: i64,
    pub outcome: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filed_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    pub resolved_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discard_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Neighbour {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub chars: usize,
    pub snippet: String,
    pub via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Neighbours {
    pub item: Item,
    pub neighbours: Vec<Neighbour>,
}

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        information: r.get(1)?,
        pen: r.get(2)?,
        kind: r.get(3)?,
        target_key: r.get(4)?,
        audience: r.get(5)?,
        expiration: r.get(6)?,
        created: r.get(7)?,
        status: r.get(8)?,
        claimed_at: r.get(9)?,
        claimed_by: r.get(10)?,
        group_id: r.get(11)?,
        receipt: r.get(12)?,
        filed_key: r.get(13)?,
        resolved_at: r.get(14)?,
        encoded_at: r.get(15)?,
        age_s: 0,
    })
}

fn age_of(conn: &Connection, now: &str, created: &str) -> Result<i64> {
    let age = conn.query_row(
        "SELECT CAST(strftime('%s', ?1) - strftime('%s', ?2) AS INTEGER)",
        params![now, created],
        |r| r.get::<_, Option<i64>>(0),
    )?;
    Ok(age.unwrap_or(0))
}

fn fetch(conn: &Connection, id: i64) -> Result<Option<Item>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM short_term WHERE id = ?1"),
            params![id],
            row_to_item,
        )
        .optional()?)
}

/// The short-term audience rule: a non-NULL audience goes through `Reader::sees`; NULL is
/// the store's default private-to-author policy, `pen:<pen>`.
fn audience_visible(reader: &Reader, pen_name: &str, stored: Option<&str>) -> bool {
    let audience = match stored {
        Some(raw) => Audience::new(raw),
        None => Audience::new(&audience::pen(pen_name)),
    };
    audience.is_ok_and(|a| reader.sees(&a))
}

/// Recover a claim that was grouped with no filed_key and whose claim is older than the hold.
pub fn recover_stale(conn: &Connection, now: &str) -> Result<usize> {
    let offset = format!("-{CLAIM_HOLD_SECS} seconds");
    Ok(conn.execute(
        "UPDATE short_term
            SET status = 'pending', claimed_at = NULL, claimed_by = NULL
          WHERE status = 'grouped'
            AND kind = 'remember'
            AND filed_key IS NULL
            AND claimed_at IS NOT NULL
            AND claimed_at <= datetime(?1, ?2)",
        params![now, offset],
    )?)
}

/// Move every expired pending/grouped remember item to short_term_discard with reason
/// `expired`. The FTS triggers remove the short_term row and index the discard row.
fn sweep_expired(conn: &Connection, now: &str) -> Result<usize> {
    let moved = conn.execute(
        "INSERT INTO short_term_discard
            (information, pen, kind, target_key, audience, expiration, created,
             discarded_at, reason, group_id, receipt)
         SELECT information, pen, kind, target_key, audience, expiration, created,
                ?1, 'expired', group_id, receipt
           FROM short_term
          WHERE kind = 'remember'
            AND status IN ('pending', 'grouped')
            AND expiration IS NOT NULL
            AND expiration <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM short_term
          WHERE kind = 'remember'
            AND status IN ('pending', 'grouped')
            AND expiration IS NOT NULL
            AND expiration <= ?1",
        params![now],
    )?;
    Ok(moved)
}

/// Atomically claim the oldest eligible pending item visible to `caller`.
///
/// Claim order is oldest first (`id ASC`). The proven caller is stamped as `claimed_by`;
/// a worker acting for a pen is that pen (no dedicated consolidator pen in v1).
pub fn claim(conn: &Connection, caller: &Pen) -> Result<Option<Item>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let now = clock::now(&tx)?;
    recover_stale(&tx, &now)?;
    sweep_expired(&tx, &now)?;
    let reader = Reader::pen(caller).in_tree(&tx).with_borrowed(&tx);
    let candidates: Vec<(i64, String, Option<String>)> = {
        let mut stmt = tx.prepare(
            "SELECT id, pen, audience FROM short_term
              WHERE status = 'pending'
                AND kind = 'remember'
                AND (expiration IS NULL OR expiration > ?1)
              ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![now], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, pen_name, audience) in candidates {
        if !audience_visible(&reader, &pen_name, audience.as_deref()) {
            continue;
        }
        let found = tx
            .query_row(
                &format!(
                    "UPDATE short_term
                        SET status = 'grouped', claimed_at = ?1, claimed_by = ?2
                      WHERE id = ?3 AND status = 'pending'
                     RETURNING {COLUMNS}"
                ),
                params![now, caller.as_str(), id],
                row_to_item,
            )
            .optional()?;
        if let Some(mut item) = found {
            item.age_s = age_of(&tx, &now, &item.created)?;
            tx.commit()?;
            return Ok(Some(item));
        }
    }
    tx.commit()?;
    Ok(None)
}

fn holder_allowed(conn: &Connection, caller: &Pen, claimed_by: &str) -> Result<bool> {
    if caller.is(claimed_by) {
        return Ok(true);
    }
    let Ok(claimer) = Pen::new(claimed_by) else {
        return Ok(false);
    };
    let (Some(caller_id), Some(claimer_id)) = (pens::id(conn, caller)?, pens::id(conn, &claimer)?)
    else {
        return Ok(false);
    };
    pens::is_below(conn, caller_id, claimer_id)
}

/// Record what one claimed item became: `create`/`rewrite` file it against an existing,
/// readable memory key; `discard` moves it to `short_term_discard` in the same transaction.
pub fn receipt(conn: &Connection, caller: &Pen, input: &ReceiptInput<'_>) -> Result<Receipt> {
    let outcome = input.outcome.trim().to_ascii_lowercase();
    if !matches!(outcome.as_str(), "create" | "rewrite" | "discard") {
        return Err(Error::Invalid(format!(
            "unknown receipt outcome `{}`; expected create|rewrite|discard",
            input.outcome
        )));
    }
    let receipt_text = input
        .receipt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let now = clock::now(&tx)?;
    let Some(item) = fetch(&tx, input.id)? else {
        return Err(Error::Invalid(format!(
            "no such short-term item: {}",
            input.id
        )));
    };
    let reader = Reader::pen(caller).in_tree(&tx).with_borrowed(&tx);
    let visible = audience_visible(&reader, &item.pen, item.audience.as_deref());
    let holder_ok = match item.claimed_by.as_deref() {
        Some(claimed_by) => holder_allowed(&tx, caller, claimed_by)?,
        None => false,
    };
    if !visible && !holder_ok {
        return Err(Error::Invalid(format!(
            "no such short-term item: {}",
            input.id
        )));
    }
    if item.status == "filed" {
        return Err(Error::Invalid(format!(
            "short-term item {} is already filed at `{}`; a receipt is recorded once",
            item.id,
            item.filed_key.as_deref().unwrap_or("")
        )));
    }
    if item.status != "grouped" || item.claimed_by.is_none() || item.claimed_at.is_none() {
        return Err(Error::Invalid(format!(
            "short-term item {} is not claimed; claim it before recording a receipt",
            item.id
        )));
    }
    if item.kind != "remember" {
        return Err(Error::Invalid(format!(
            "short-term item {} has kind `{}`; short_term_receipt records remember items only \
             (forget execution belongs to #400)",
            item.id, item.kind
        )));
    }
    let claimed_by = item.claimed_by.clone().unwrap_or_default();
    if !holder_ok {
        return Err(Error::Forbidden(format!(
            "short-term item {} is claimed by `{claimed_by}`, not `{caller}`; only the pen that \
             holds the claim or an ancestor may receipt it",
            item.id
        )));
    }
    if item
        .expiration
        .as_deref()
        .is_some_and(|at| at <= now.as_str())
    {
        tx.execute(
            "INSERT INTO short_term_discard
                (information, pen, kind, target_key, audience, expiration, created,
                 discarded_at, reason, group_id, receipt)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'expired', ?9, ?10)",
            params![
                item.information,
                item.pen,
                item.kind,
                item.target_key.as_deref(),
                item.audience.as_deref(),
                item.expiration.as_deref(),
                item.created,
                now,
                item.group_id.as_deref(),
                receipt_text.as_deref(),
            ],
        )?;
        let discard_id = tx.last_insert_rowid();
        tx.execute("DELETE FROM short_term WHERE id = ?1", params![item.id])?;
        tx.commit()?;
        return Ok(Receipt {
            item_id: item.id,
            outcome: "expired".to_string(),
            status: "discarded".to_string(),
            filed_key: None,
            reason: Some("expired".to_string()),
            receipt: receipt_text,
            resolved_at: now,
            discard_id: Some(discard_id),
        });
    }
    let threshold: String = tx.query_row(
        "SELECT datetime(?1, ?2)",
        params![now, format!("-{CLAIM_HOLD_SECS} seconds")],
        |r| r.get(0),
    )?;
    if item
        .claimed_at
        .as_deref()
        .is_some_and(|at| at <= threshold.as_str())
    {
        return Err(Error::Invalid(format!(
            "short-term item {} has a stale claim (older than {CLAIM_HOLD_SECS}s); claim it again \
             before recording a receipt",
            item.id
        )));
    }
    match outcome.as_str() {
        "create" | "rewrite" => {
            let filed_raw = input
                .filed_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::Invalid(format!(
                        "receipt outcome `{outcome}` requires `filed_key`: the memory key the item \
                         became"
                    ))
                })?;
            let key = Key::new(filed_raw)?;
            if crate::store::get(&tx, key.as_str())?.is_none() {
                return Err(Error::Invalid(format!(
                    "filed_key `{key}` does not name a live memory row; a receipt for a missing \
                     row is a lie"
                )));
            }
            let reader = Reader::pen(caller).in_tree(&tx).with_borrowed(&tx);
            let resolver = AudienceResolver::new(&reader);
            if !resolver.allows_at(&tx, key.as_str(), &now)? {
                return Err(Error::Invalid(format!(
                    "filed_key `{key}` does not name an existing memory row you can read; a \
                     receipt for a missing row is a lie"
                )));
            }
            tx.execute(
                "UPDATE short_term
                    SET filed_key = ?1, receipt = ?2, status = 'filed', resolved_at = ?3
                  WHERE id = ?4",
                params![key.as_str(), receipt_text.as_deref(), now, item.id],
            )?;
            tx.commit()?;
            Ok(Receipt {
                item_id: item.id,
                outcome,
                status: "filed".to_string(),
                filed_key: Some(key.to_string()),
                reason: None,
                receipt: receipt_text,
                resolved_at: now,
                discard_id: None,
            })
        }
        "discard" => {
            let reason = input
                .reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::Invalid(
                        "receipt outcome `discard` requires `reason`: why the item was dropped"
                            .to_string(),
                    )
                })?
                .to_string();
            tx.execute(
                "INSERT INTO short_term_discard
                    (information, pen, kind, target_key, audience, expiration, created,
                     discarded_at, reason, group_id, receipt)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    item.information,
                    item.pen,
                    item.kind,
                    item.target_key.as_deref(),
                    item.audience.as_deref(),
                    item.expiration.as_deref(),
                    item.created,
                    now,
                    reason,
                    item.group_id.as_deref(),
                    receipt_text.as_deref(),
                ],
            )?;
            let discard_id = tx.last_insert_rowid();
            tx.execute("DELETE FROM short_term WHERE id = ?1", params![item.id])?;
            tx.commit()?;
            Ok(Receipt {
                item_id: item.id,
                outcome,
                status: "discarded".to_string(),
                filed_key: None,
                reason: Some(reason),
                receipt: receipt_text,
                resolved_at: now,
                discard_id: Some(discard_id),
            })
        }
        _ => unreachable!("outcome checked above"),
    }
}

/// List queue rows visible to `reader`, oldest first. Read-only: no sweep, no visits/audit.
pub fn list(
    conn: &Connection,
    reader: &Reader,
    status: Option<&str>,
    limit: usize,
) -> Result<Vec<Item>> {
    let now = clock::now(conn)?;
    let status = status
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pending");
    if !matches!(status, "pending" | "grouped" | "filed") {
        return Err(Error::Invalid(format!(
            "unknown short-term status `{status}`; expected pending|grouped|filed"
        )));
    }
    let limit = limit.clamp(1, MAX_LIST_LIMIT);
    let rows: Vec<Item> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM short_term
              WHERE status = ?1
                AND (expiration IS NULL OR expiration > ?2)
              ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(params![status, now], row_to_item)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut out = Vec::new();
    for mut item in rows {
        if !audience_visible(reader, &item.pen, item.audience.as_deref()) {
            continue;
        }
        item.age_s = age_of(conn, &now, &item.created)?;
        out.push(item);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// Advisory long-term neighbours for one short-term item: semantic + lexical via
/// `search::run` (the existing search path and visibility rules). No visits/audit bump.
pub fn neighbours(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    reader: &Reader,
    id: i64,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<Neighbours> {
    let now = clock::now(conn)?;
    let Some(mut item) = fetch(conn, id)? else {
        return Err(Error::Invalid(format!("no such short-term item: {id}")));
    };
    if !audience_visible(reader, &item.pen, item.audience.as_deref()) {
        return Err(Error::Invalid(format!("no such short-term item: {id}")));
    }
    if item
        .expiration
        .as_deref()
        .is_some_and(|at| at <= now.as_str())
    {
        return Err(Error::Invalid(format!(
            "no such short-term item: {id} (expired)"
        )));
    }
    item.age_s = age_of(conn, &now, &item.created)?;
    let limit = limit.clamp(1, MAX_NEIGHBOURS);
    let query = Query {
        text: Some(item.information.clone()),
        k: limit,
        max_distance,
        ..Default::default()
    };
    let bundle = search::run(conn, embedder, reader, &query)?;
    let mut neighbours = Vec::new();
    for hit in bundle.hits.into_iter().take(limit) {
        let snippet = crate::store::get(conn, &hit.key)?
            .map(|memory| search::snippet(&memory.body, search::SNIPPET_CHARS))
            .unwrap_or_default();
        neighbours.push(Neighbour {
            key: hit.key,
            title: hit.title,
            tags: hit.tags,
            chars: hit.chars,
            snippet,
            via: hit.via.name().to_string(),
            distance: hit.distance,
            score: hit.score,
        });
    }
    Ok(Neighbours { item, neighbours })
}

pub const DEFAULT_GROUP_LIMIT: usize = 8;
pub const MAX_GROUP_LIMIT: usize = 50;
pub const DEFAULT_HOLD_SECS: i64 = 900;
pub const HOLD_CONFIG_KEY: &str = "short_term_hold_secs";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupItem {
    pub id: i64,
    pub information: String,
    pub pen: String,
    pub created: String,
    pub expiration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPull {
    pub group_id: Option<String>,
    pub items: Vec<GroupItem>,
    pub lexical_error: Option<String>,
    pub semantic_error: Option<String>,
}

fn seed_hold_secs(conn: &Connection, reader: &Reader) -> Result<i64> {
    let Some(item) = config::get(conn, reader, HOLD_CONFIG_KEY)? else {
        return Ok(DEFAULT_HOLD_SECS);
    };
    let secs = item.value.trim().parse::<i64>().map_err(|_| {
        Error::Invalid(format!(
            "config `{HOLD_CONFIG_KEY}` must be a non-negative integer number of seconds, got `{}`",
            item.value
        ))
    })?;
    if secs < 0 {
        return Err(Error::Invalid(format!(
            "config `{HOLD_CONFIG_KEY}` must be non-negative, got `{secs}`"
        )));
    }
    Ok(secs)
}

fn compact_stamp(now: &str) -> String {
    now.chars().filter(char::is_ascii_digit).collect()
}

pub fn group_pull(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    reader: &Reader,
    caller: &Pen,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    group_pull_with(conn, embedder, None, reader, caller, limit, max_distance)
}

pub(crate) fn group_pull_with(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    embedder_error: Option<&str>,
    reader: &Reader,
    caller: &Pen,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    let limit = limit.clamp(1, MAX_GROUP_LIMIT);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let now = clock::now(&tx)?;
    recover_stale(&tx, &now)?;
    sweep_expired(&tx, &now)?;
    let hold = seed_hold_secs(&tx, reader)?;
    let offset = format!("-{hold} seconds");
    let cutoff: String = tx.query_row("SELECT datetime(?1, ?2)", params![now, offset], |r| {
        r.get(0)
    })?;
    let candidates: Vec<Item> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM short_term
              WHERE status = 'pending'
                AND kind = 'remember'
                AND claimed_at IS NULL
                AND claimed_by IS NULL
                AND (expiration IS NULL OR expiration > ?1)
                AND created <= ?2
              ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(params![now, cutoff], row_to_item)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let Some(seed) = candidates
        .into_iter()
        .find(|item| audience_visible(reader, &item.pen, item.audience.as_deref()))
    else {
        tx.commit()?;
        return Ok(GroupPull {
            group_id: None,
            items: Vec::new(),
            lexical_error: None,
            semantic_error: None,
        });
    };
    let eligible_rows: Vec<Item> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM short_term
              WHERE status = 'pending'
                AND kind = 'remember'
                AND claimed_at IS NULL
                AND claimed_by IS NULL
                AND (expiration IS NULL OR expiration > ?1)
                AND id <> ?2
              ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(params![now, seed.id], row_to_item)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let eligible: HashMap<i64, Item> = eligible_rows
        .into_iter()
        .filter(|item| audience_visible(reader, &item.pen, item.audience.as_deref()))
        .map(|item| (item.id, item))
        .collect();
    let mut lexical_error = None;
    let mut lex_hits: HashMap<i64, f64> = HashMap::new();
    if let Some(expr) = index::fts::match_expr(&seed.information) {
        let result = (|| -> Result<Vec<(i64, f64)>> {
            let mut stmt = tx.prepare(
                "SELECT rowid, bm25(short_term_fts) FROM short_term_fts
                  WHERE short_term_fts MATCH ?1 ORDER BY rank",
            )?;
            let rows = stmt.query_map(params![expr], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })();
        match result {
            Ok(rows) => {
                for (id, score) in rows {
                    if eligible.contains_key(&id) {
                        lex_hits.insert(id, score);
                    }
                }
            }
            Err(err) => lexical_error = Some(err.to_string()),
        }
    }
    let mut semantic_error = None;
    let mut sem_hits: HashMap<i64, f32> = HashMap::new();
    let table_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'short_term_vec')",
            [],
            |r| Ok(r.get::<_, i64>(0)? != 0),
        )
        .unwrap_or(false);
    let mut sem_reasons = Vec::new();
    if !table_exists {
        sem_reasons.push("short_term_vec table is absent".to_string());
    }
    if embedder.is_none() {
        match embedder_error {
            Some(err) => sem_reasons.push(format!("embedder is unavailable: {err}")),
            None => sem_reasons.push("embedder is unavailable".to_string()),
        }
    }
    if !sem_reasons.is_empty() {
        semantic_error = Some(format!(
            "semantic leg unavailable: {}",
            sem_reasons.join("; ")
        ));
    } else if let Some(embedder) = embedder {
        let vector = (|| -> Result<Vec<f32>> {
            let stored: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT embedding FROM short_term_vec WHERE vector_id = ?1",
                    params![seed.id],
                    |r| r.get(0),
                )
                .optional()?;
            match stored {
                Some(blob) => Ok(index::vec::from_blob(&blob)),
                None => embedder.embed_query(&seed.information),
            }
        })();
        match vector {
            Err(err) => semantic_error = Some(format!("semantic leg failed: {err}")),
            Ok(vector) => {
                let total: i64 = tx
                    .query_row("SELECT count(*) FROM short_term_vec", [], |r| r.get(0))
                    .unwrap_or(0);
                if total > 0 {
                    let result = (|| -> Result<Vec<(i64, f32)>> {
                        let mut stmt = tx.prepare(
                            "SELECT vector_id, distance FROM short_term_vec
                              WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance",
                        )?;
                        let rows = stmt
                            .query_map(params![index::vec::to_blob(&vector), total], |r| {
                                Ok((r.get(0)?, r.get(1)?))
                            })?;
                        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
                    })();
                    match result {
                        Ok(rows) => {
                            for (id, distance) in rows {
                                if eligible.contains_key(&id)
                                    && max_distance.is_none_or(|max| distance <= max)
                                {
                                    sem_hits.insert(id, distance);
                                }
                            }
                        }
                        Err(err) => semantic_error = Some(format!("semantic leg failed: {err}")),
                    }
                }
            }
        }
    }
    let mut ids = BTreeSet::new();
    ids.extend(lex_hits.keys().copied());
    ids.extend(sem_hits.keys().copied());
    let mut items = vec![GroupItem {
        id: seed.id,
        information: seed.information.clone(),
        pen: seed.pen.clone(),
        created: seed.created.clone(),
        expiration: seed.expiration.clone(),
        via: None,
        distance: None,
        score: None,
    }];
    for id in ids.into_iter().take(limit) {
        let Some(item) = eligible.get(&id) else {
            continue;
        };
        let has_lex = lex_hits.contains_key(&id);
        let has_sem = sem_hits.contains_key(&id);
        let via = match (has_lex, has_sem) {
            (true, true) => "both",
            (true, false) => "lexical",
            (false, true) => "semantic",
            (false, false) => continue,
        };
        items.push(GroupItem {
            id: item.id,
            information: item.information.clone(),
            pen: item.pen.clone(),
            created: item.created.clone(),
            expiration: item.expiration.clone(),
            via: Some(via.to_string()),
            distance: sem_hits.get(&id).copied(),
            score: lex_hits.get(&id).copied(),
        });
    }
    let group_id = format!("stg-{}-{}", seed.id, compact_stamp(&now));
    for item in &items {
        let changed = tx.execute(
            "UPDATE short_term
                SET status = 'grouped', claimed_at = ?1, claimed_by = ?2, group_id = ?3
              WHERE id = ?4 AND status = 'pending' AND claimed_at IS NULL AND claimed_by IS NULL",
            params![now, caller.as_str(), group_id, item.id],
        )?;
        if changed != 1 {
            return Err(Error::Invalid(format!(
                "short-term item {} changed while grouping; nothing was grouped",
                item.id
            )));
        }
    }
    tx.commit()?;
    Ok(GroupPull {
        group_id: Some(group_id),
        items,
        lexical_error,
        semantic_error,
    })
}

pub fn group(conn: &Connection, reader: &Reader, group_id: &str) -> Result<Vec<Item>> {
    let group_id = group_id.trim();
    if group_id.is_empty() {
        return Err(Error::Invalid("`group_id` is required".to_string()));
    }
    let now = clock::now(conn)?;
    let rows: Vec<Item> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM short_term
              WHERE group_id = ?1
                AND (expiration IS NULL OR expiration > ?2)
              ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(params![group_id, now], row_to_item)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut out = Vec::new();
    for mut item in rows {
        if !audience_visible(reader, &item.pen, item.audience.as_deref()) {
            continue;
        }
        item.age_s = age_of(conn, &now, &item.created)?;
        out.push(item);
    }
    Ok(out)
}
