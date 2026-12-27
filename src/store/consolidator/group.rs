use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::{clock, config};

use super::{CLAIM_HOLD_SECS, COLUMNS, Item, age_of, recover_stale, row_to_item, sweep_expired};

pub const DEFAULT_GROUP_LIMIT: usize = 40;
pub const MAX_GROUP_LIMIT: usize = 50;
pub const DEFAULT_HOLD_SECS: i64 = 3600;
pub const HOLD_CONFIG_KEY: &str = "short_term_hold_secs";
pub const DEFAULT_GROUP_MAX_DISTANCE: f32 = 0.52;
pub const MAX_DISTANCE_CONFIG_KEY: &str = "short_term_group_max_distance";
pub const DEFAULT_BUCKET_CAP: usize = 40;
pub const BUCKET_CAP_CONFIG_KEY: &str = "short_term_group_bucket_cap";

/// One normaliser for the queue's subject_key partition (lowercase, non-[a-z0-9] runs -> '-', trim).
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Partition {
    Subject(i64),
    Key(String),
}

fn partition_of(item: &Item) -> Partition {
    match item.subject_id {
        Some(id) => Partition::Subject(id),
        None => Partition::Key(normalise_subject_key(&item.subject_key)),
    }
}

fn group_max_distance(conn: &Connection, requested: Option<f32>) -> Result<f32> {
    // The short-term grouping config item wins when present (seeded 0.52 by 0081);
    // fall back to the caller's session default, then the built-in default.
    let Some(item) = config::get(conn, MAX_DISTANCE_CONFIG_KEY)? else {
        return Ok(requested.unwrap_or(DEFAULT_GROUP_MAX_DISTANCE));
    };
    item.value.trim().parse::<f32>().map_err(|_| {
        Error::Invalid(format!(
            "config `{MAX_DISTANCE_CONFIG_KEY}` must be a number, got `{}`",
            item.value
        ))
    })
}

fn bucket_cap(conn: &Connection) -> Result<usize> {
    let Some(item) = config::get(conn, BUCKET_CAP_CONFIG_KEY)? else {
        return Ok(DEFAULT_BUCKET_CAP);
    };
    let cap = item.value.trim().parse::<usize>().map_err(|_| {
        Error::Invalid(format!(
            "config `{BUCKET_CAP_CONFIG_KEY}` must be a positive integer, got `{}`",
            item.value
        ))
    })?;
    Ok(cap.clamp(1, MAX_GROUP_LIMIT))
}

/// sqlite-vec 0.1.9 caps `k` on vec0 KNN queries at `SQLITE_VEC_VEC0_K_MAX`.
/// Larger searches iterate over candidate id sets in batches of this size.
const K_MAX: usize = 4096;

fn knn_query(
    conn: &Connection,
    query: &[u8],
    k: usize,
    candidates: Option<&[i64]>,
) -> Result<Vec<(i64, f32)>> {
    debug_assert!(k <= K_MAX);
    let k = i64::try_from(k).map_err(|_| Error::Config("k too large".into()))?;
    let mut out = Vec::new();
    if let Some(ids) = candidates {
        if ids.is_empty() {
            return Ok(out);
        }
        debug_assert!(ids.len() <= K_MAX);
        if ids.len() == 1 {
            // SQLite folds a one-element `IN (?)` into an equality that vec0
            // post-filters instead of pushing into the KNN scan, so read the
            // single candidate directly and compute its distance.
            let mut stmt = conn.prepare(
                "SELECT vector_id, vec_distance_cosine(embedding, ?1) FROM short_term_vec
                  WHERE vector_id = ?2",
            )?;
            let mut rows = stmt.query(params![query, ids[0]])?;
            while let Some(row) = rows.next()? {
                out.push((row.get(0)?, row.get(1)?));
            }
            return Ok(out);
        }
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT vector_id, distance FROM short_term_vec
              WHERE embedding MATCH ? AND k = ? AND vector_id IN ({placeholders})
              ORDER BY distance"
        );
        let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(ids.len() + 2);
        values.push(rusqlite::types::Value::from(query.to_vec()));
        values.push(rusqlite::types::Value::from(k));
        values.extend(ids.iter().copied().map(rusqlite::types::Value::from));
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT vector_id, distance FROM short_term_vec
              WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance",
        )?;
        let mut rows = stmt.query(params![query, k])?;
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
    }
    Ok(out)
}

fn semantic_knn(conn: &Connection, query: &[f32], total: usize) -> Result<Vec<(i64, f32)>> {
    if query.is_empty() {
        return Err(Error::Config("empty query vector".into()));
    }
    if total == 0 {
        return Ok(Vec::new());
    }
    let blob = index::vec::to_blob(query);
    if total <= K_MAX {
        return knn_query(conn, &blob, total, None);
    }
    let mut stmt = conn.prepare("SELECT vector_id FROM short_term_vec ORDER BY vector_id")?;
    let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
    let ids = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut hits = Vec::with_capacity(ids.len());
    for batch in ids.chunks(K_MAX) {
        hits.extend(knn_query(conn, &blob, batch.len(), Some(batch))?);
    }
    hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    Ok(hits)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupItem {
    pub id: i64,
    pub information: String,
    pub subject_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<i64>,
    pub facts: Vec<String>,
    pub tags: Vec<String>,
    pub affects: Vec<String>,
    pub pen: String,
    pub created: String,
    pub expiration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPull {
    pub group_id: Option<String>,
    pub items: Vec<GroupItem>,
    /// Read-only wake signal: grouped un-filed claims older than the hold that a pull would recover.
    pub stale_claims: i64,
    /// Read-only wake signal: expired pending/grouped items that a pull would sweep to discard.
    pub expired: i64,
    pub semantic_error: Option<String>,
}

fn recovery_counts(conn: &Connection, now: &str) -> Result<(i64, i64)> {
    let threshold: String = conn.query_row(
        "SELECT datetime(?1, ?2)",
        params![now, format!("-{CLAIM_HOLD_SECS} seconds")],
        |r| r.get(0),
    )?;
    let stale_claims: i64 = conn.query_row(
        "SELECT count(*) FROM short_term
          WHERE status = 'grouped'
            AND kind = 'remember'
            AND filed_key IS NULL
            AND claimed_at IS NOT NULL
            AND claimed_at <= ?1",
        params![threshold],
        |r| r.get(0),
    )?;
    let expired: i64 = conn.query_row(
        "SELECT count(*) FROM short_term
          WHERE kind = 'remember'
            AND status IN ('pending', 'grouped')
            AND expiration IS NOT NULL
            AND expiration <= ?1",
        params![now],
        |r| r.get(0),
    )?;
    Ok((stale_claims, expired))
}

fn seed_hold_secs(conn: &Connection) -> Result<i64> {
    let Some(item) = config::get(conn, HOLD_CONFIG_KEY)? else {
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

pub fn group_peek(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    select_group(conn, embedder, None, None, limit, max_distance)
}

pub fn group_pull(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    caller: &Pen,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    select_group(conn, embedder, None, Some(caller), limit, max_distance)
}

pub(crate) fn group_pull_with(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    embedder_error: Option<&str>,
    caller: &Pen,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    select_group(
        conn,
        embedder,
        embedder_error,
        Some(caller),
        limit,
        max_distance,
    )
}

fn select_group(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    embedder_error: Option<&str>,
    caller: Option<&Pen>,
    _limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    let tx = rusqlite::Transaction::new_unchecked(
        conn,
        if caller.is_some() {
            rusqlite::TransactionBehavior::Immediate
        } else {
            rusqlite::TransactionBehavior::Deferred
        },
    )?;
    let now = clock::now(&tx)?;
    if caller.is_some() {
        recover_stale(&tx, &now)?;
        sweep_expired(&tx, &now)?;
    }
    let (stale_claims, expired) = if caller.is_none() {
        recovery_counts(&tx, &now)?
    } else {
        (0, 0)
    };
    let hold = seed_hold_secs(&tx)?;
    let offset = format!("-{hold} seconds");
    let cutoff: String = tx.query_row("SELECT datetime(?1, ?2)", params![now, offset], |r| {
        r.get(0)
    })?;
    let pending: Vec<Item> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM short_term
              WHERE status = 'pending'
                AND kind = 'remember'
                AND claimed_at IS NULL
                AND claimed_by IS NULL
                AND (expiration IS NULL OR expiration > ?1)
              ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(params![now], row_to_item)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let Some(seed) = pending
        .iter()
        .find(|item| item.created.as_str() <= cutoff.as_str())
        .cloned()
    else {
        tx.commit()?;
        return Ok(GroupPull {
            group_id: None,
            items: Vec::new(),
            stale_claims,
            expired,
            semantic_error: None,
        });
    };
    let seed_partition = partition_of(&seed);
    let gap = group_max_distance(&tx, max_distance)?;
    let cap = bucket_cap(&tx)?;

    // Whole same-partition bucket: subject_id when set, else normalised subject_key.
    let mut bucket: Vec<Item> = pending
        .into_iter()
        .filter(|item| partition_of(item) == seed_partition)
        .collect();

    let mut semantic_error = None;
    let mut sem_hits: HashMap<i64, f32> = HashMap::new();
    {
        let table_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'short_term_vec')",
            [],
            |r| Ok(r.get::<_, i64>(0)? != 0),
        )?;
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
                    let result = (|| -> Result<Vec<(i64, f32)>> {
                        let total: i64 =
                            tx.query_row("SELECT count(*) FROM short_term_vec", [], |r| r.get(0))?;
                        let total = usize::try_from(total)
                            .map_err(|_| Error::Config("short_term_vec count overflow".into()))?;
                        semantic_knn(&tx, &vector, total)
                    })();
                    match result {
                        Ok(rows) => {
                            let ids: HashSet<i64> = bucket.iter().map(|item| item.id).collect();
                            for (id, distance) in rows {
                                if ids.contains(&id) && distance <= gap {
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

    // Seed first, then semantic seed-anchored order within the bucket (within gap by distance,
    // beyond/without a vector by id), capped by the configurable bucket cap.
    let mut rest: Vec<Item> = bucket.drain(..).filter(|item| item.id != seed.id).collect();
    rest.sort_by(|a, b| {
        let da = sem_hits.get(&a.id).copied();
        let db = sem_hits.get(&b.id).copied();
        match (da, db) {
            (Some(x), Some(y)) => x.total_cmp(&y).then_with(|| a.id.cmp(&b.id)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.id.cmp(&b.id),
        }
    });
    let mut items = vec![GroupItem {
        id: seed.id,
        information: seed.information.clone(),
        subject_key: seed.subject_key.clone(),
        subject_id: seed.subject_id,
        facts: seed.facts.clone(),
        tags: seed.tags.clone(),
        affects: seed.affects.clone(),
        pen: seed.pen.clone(),
        created: seed.created.clone(),
        expiration: seed.expiration.clone(),
        via: None,
        distance: None,
    }];
    for item in rest.into_iter().take(cap.saturating_sub(1)) {
        items.push(GroupItem {
            id: item.id,
            information: item.information,
            subject_key: item.subject_key,
            subject_id: item.subject_id,
            facts: item.facts,
            tags: item.tags,
            affects: item.affects,
            pen: item.pen,
            created: item.created,
            expiration: item.expiration,
            via: Some("same-subject".to_string()),
            distance: sem_hits.get(&item.id).copied(),
        });
    }
    let group_id = if let Some(caller) = caller {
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
        Some(group_id)
    } else {
        None
    };
    tx.commit()?;
    Ok(GroupPull {
        group_id,
        items,
        stale_claims,
        expired,
        semantic_error,
    })
}

pub fn group(conn: &Connection, group_id: &str) -> Result<Vec<Item>> {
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
        item.age_s = age_of(conn, &now, &item.created)?;
        out.push(item);
    }
    Ok(out)
}
