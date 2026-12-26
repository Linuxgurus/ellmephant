use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::audience::Reader;
use crate::store::{clock, config};

use super::{
    CLAIM_HOLD_SECS, COLUMNS, Item, age_of, audience_visible, recover_stale, row_to_item,
    sweep_expired,
};

pub const DEFAULT_GROUP_LIMIT: usize = 8;
pub const MAX_GROUP_LIMIT: usize = 50;
pub const DEFAULT_HOLD_SECS: i64 = 3600;
pub const HOLD_CONFIG_KEY: &str = "short_term_hold_secs";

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
    pub about: String,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPull {
    pub group_id: Option<String>,
    pub items: Vec<GroupItem>,
    /// Read-only wake signal: grouped un-filed claims older than the hold that a pull would recover.
    pub stale_claims: i64,
    /// Read-only wake signal: expired pending/grouped items that a pull would sweep to discard.
    pub expired: i64,
    pub lexical_error: Option<String>,
    pub semantic_error: Option<String>,
}

fn recovery_counts(conn: &Connection, reader: &Reader, now: &str) -> Result<(i64, i64)> {
    let threshold: String = conn.query_row(
        "SELECT datetime(?1, ?2)",
        params![now, format!("-{CLAIM_HOLD_SECS} seconds")],
        |r| r.get(0),
    )?;
    let stale_rows: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience FROM short_term
              WHERE status = 'grouped'
                AND kind = 'remember'
                AND filed_key IS NULL
                AND claimed_at IS NOT NULL
                AND claimed_at <= ?1",
        )?;
        let rows = stmt.query_map(params![threshold], |r| {
            Ok((r.get(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let stale_claims = stale_rows
        .into_iter()
        .filter(|(pen, aud)| audience_visible(reader, pen, aud.as_deref()))
        .count() as i64;
    let expired_rows: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience FROM short_term
              WHERE kind = 'remember'
                AND status IN ('pending', 'grouped')
                AND expiration IS NOT NULL
                AND expiration <= ?1",
        )?;
        let rows = stmt.query_map(params![now], |r| {
            Ok((r.get(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let expired = expired_rows
        .into_iter()
        .filter(|(pen, aud)| audience_visible(reader, pen, aud.as_deref()))
        .count() as i64;
    Ok((stale_claims, expired))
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

pub fn group_peek(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    reader: &Reader,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    select_group(conn, embedder, None, reader, None, limit, max_distance)
}

pub fn group_pull(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    reader: &Reader,
    caller: &Pen,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    select_group(
        conn,
        embedder,
        None,
        reader,
        Some(caller),
        limit,
        max_distance,
    )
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
    select_group(
        conn,
        embedder,
        embedder_error,
        reader,
        Some(caller),
        limit,
        max_distance,
    )
}

fn select_group(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    embedder_error: Option<&str>,
    reader: &Reader,
    caller: Option<&Pen>,
    limit: usize,
    max_distance: Option<f32>,
) -> Result<GroupPull> {
    let limit = limit.clamp(1, MAX_GROUP_LIMIT);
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
        recovery_counts(&tx, reader, &now)?
    } else {
        (0, 0)
    };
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
            stale_claims,
            expired,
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
    let about_key = seed.about.trim().to_lowercase();
    let mut about_hits: Vec<i64> = if about_key.is_empty() {
        Vec::new()
    } else {
        eligible
            .values()
            .filter(|item| item.about.trim().to_lowercase() == about_key)
            .map(|item| item.id)
            .collect()
    };
    about_hits.sort_unstable();
    let mut ids = BTreeSet::new();
    ids.extend(about_hits.iter().copied());
    ids.extend(lex_hits.keys().copied());
    ids.extend(sem_hits.keys().copied());
    let mut ranked: Vec<i64> = ids.into_iter().collect();
    ranked.sort_by(|a, b| {
        let a_about = about_hits.binary_search(a).is_ok();
        let b_about = about_hits.binary_search(b).is_ok();
        if a_about != b_about {
            return if a_about {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        match (sem_hits.get(a), sem_hits.get(b)) {
            (Some(da), Some(db)) => da.total_cmp(db).then_with(|| a.cmp(b)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => {
                let sa = lex_hits.get(a).copied().unwrap_or(f64::INFINITY);
                let sb = lex_hits.get(b).copied().unwrap_or(f64::INFINITY);
                sa.total_cmp(&sb).then_with(|| a.cmp(b))
            }
        }
    });
    let mut items = vec![GroupItem {
        id: seed.id,
        information: seed.information.clone(),
        about: seed.about.clone(),
        facts: seed.facts.clone(),
        tags: seed.tags.clone(),
        affects: seed.affects.clone(),
        pen: seed.pen.clone(),
        created: seed.created.clone(),
        expiration: seed.expiration.clone(),
        via: None,
        distance: None,
        score: None,
    }];
    for id in ranked.into_iter().take(limit) {
        let Some(item) = eligible.get(&id) else {
            continue;
        };
        let has_about = about_hits.binary_search(&id).is_ok();
        let has_lex = lex_hits.contains_key(&id);
        let has_sem = sem_hits.contains_key(&id);
        let via = match (has_about, has_lex, has_sem) {
            (true, true, true) => "about+both",
            (true, true, false) => "about+lexical",
            (true, false, true) => "about+semantic",
            (true, false, false) => "about",
            (false, true, true) => "both",
            (false, true, false) => "lexical",
            (false, false, true) => "semantic",
            (false, false, false) => continue,
        };
        items.push(GroupItem {
            id: item.id,
            information: item.information.clone(),
            about: item.about.clone(),
            facts: item.facts.clone(),
            tags: item.tags.clone(),
            affects: item.affects.clone(),
            pen: item.pen.clone(),
            created: item.created.clone(),
            expiration: item.expiration.clone(),
            via: Some(via.to_string()),
            distance: sem_hits.get(&id).copied(),
            score: lex_hits.get(&id).copied(),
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
