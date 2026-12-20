use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::audience::Reader;
use crate::store::{clock, config};

use super::{COLUMNS, Item, age_of, audience_visible, recover_stale, row_to_item, sweep_expired};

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
