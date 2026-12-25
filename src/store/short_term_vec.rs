use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;

use crate::db::meta;
use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index;
use crate::names::Audience;
use crate::store::audience::{self, Reader};
use crate::store::clock;

pub const TABLE: &str = "short_term_vec";

pub const SCHEMA: i32 = 54;

pub const DEFAULT_LIMIT: usize = 10;

/// sqlite-vec 0.1.9 caps `k` on vec0 KNN queries at `SQLITE_VEC_VEC0_K_MAX`.
/// Larger searches iterate over candidate id sets in batches of this size.
pub const K_MAX: usize = 4096;

#[derive(Debug, Clone, Serialize)]
pub struct ShortTermItem {
    pub id: i64,
    pub information: String,
    pub about: String,
    pub facts: Vec<String>,
    pub tags: Vec<String>,
    pub created: String,
    pub expiration: Option<String>,
    pub status: String,
    pub pen: String,
    pub provisional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub id: i64,
    pub information: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub pending: i64,
    pub oldest_s: Option<i64>,
}

fn table_exists(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1)",
        params![TABLE],
        |r| r.get(0),
    )?)
}

pub fn ensure(conn: &Connection, dim: usize) -> Result<()> {
    if dim == 0 {
        return Err(Error::Config("embedder dim must be > 0".into()));
    }
    match index::vec::stored_dim(conn)? {
        Some(existing) if existing != dim => {
            return Err(Error::Config(format!(
                "vector dim changed ({existing} -> {dim}); call the `memory_reembed` tool (PLAN.md P9)"
            )));
        }
        Some(_) => {}
        None => meta::set(conn, meta::DIM, &dim.to_string())?,
    }
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {TABLE} USING vec0(\
         vector_id INTEGER PRIMARY KEY, \
         embedding float[{dim}] distance_metric=cosine)"
    ))?;
    Ok(())
}

pub fn upsert(tx: &Transaction, id: i64, vector: &[f32]) -> Result<()> {
    if vector.is_empty() {
        return Err(Error::Config("refusing to store an empty vector".into()));
    }
    tx.execute_batch("SAVEPOINT short_term_vec_upsert")?;
    let written = tx
        .execute(
            &format!("DELETE FROM {TABLE} WHERE vector_id = ?1"),
            params![id],
        )
        .and_then(|_| {
            tx.execute(
                &format!("INSERT INTO {TABLE}(vector_id, embedding) VALUES (?1, ?2)"),
                params![id, index::vec::to_blob(vector)],
            )
        });
    match written {
        Ok(_) => tx.execute_batch("RELEASE short_term_vec_upsert")?,
        Err(err) => {
            tx.execute_batch("ROLLBACK TO short_term_vec_upsert; RELEASE short_term_vec_upsert")?;
            return Err(err.into());
        }
    }
    Ok(())
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Vec<f32>>> {
    if !table_exists(conn)? {
        return Ok(None);
    }
    let blob: Option<Vec<u8>> = conn
        .query_row(
            &format!("SELECT embedding FROM {TABLE} WHERE vector_id = ?1"),
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(blob.map(|b| index::vec::from_blob(&b)))
}

pub fn count(conn: &Connection) -> Result<i64> {
    if !table_exists(conn)? {
        return Ok(0);
    }
    Ok(conn.query_row(&format!("SELECT count(*) FROM {TABLE}"), [], |r| r.get(0))?)
}

fn knn_query(
    conn: &Connection,
    query: &[f32],
    k: usize,
    candidates: Option<&[i64]>,
) -> Result<Vec<(i64, f32)>> {
    debug_assert!(k <= K_MAX);
    let k = i64::try_from(k).map_err(|_| Error::Config("k too large".into()))?;
    let blob = index::vec::to_blob(query);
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
            let sql = format!(
                "SELECT vector_id, vec_distance_cosine(embedding, ?1) FROM {TABLE} \
                 WHERE vector_id = ?2"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params![blob, ids[0]])?;
            while let Some(row) = rows.next()? {
                out.push((row.get(0)?, row.get(1)?));
            }
            return Ok(out);
        }
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT vector_id, distance FROM {TABLE} \
             WHERE embedding MATCH ? AND k = ? AND vector_id IN ({placeholders}) \
             ORDER BY distance"
        );
        let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(ids.len() + 2);
        values.push(rusqlite::types::Value::from(blob));
        values.push(rusqlite::types::Value::from(k));
        values.extend(ids.iter().copied().map(rusqlite::types::Value::from));
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
    } else {
        let mut stmt = conn.prepare(&format!(
            "SELECT vector_id, distance FROM {TABLE} \
             WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance"
        ))?;
        let mut rows = stmt.query(params![blob, k])?;
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
    }
    Ok(out)
}

fn vector_ids(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(&format!("SELECT vector_id FROM {TABLE} ORDER BY vector_id"))?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn sort_hits(hits: &mut [(i64, f32)]) {
    hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
}

fn knn_all(conn: &Connection, query: &[f32], ids: &[i64]) -> Result<Vec<(i64, f32)>> {
    if query.is_empty() {
        return Err(Error::Config("empty query vector".into()));
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut hits = Vec::with_capacity(ids.len());
    for batch in ids.chunks(K_MAX) {
        hits.extend(knn_query(conn, query, batch.len(), Some(batch))?);
    }
    sort_hits(&mut hits);
    Ok(hits)
}

fn knn_batched(conn: &Connection, query: &[f32], ids: &[i64], k: usize) -> Result<Vec<(i64, f32)>> {
    if query.is_empty() {
        return Err(Error::Config("empty query vector".into()));
    }
    if k == 0 || ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut hits = Vec::new();
    for batch in ids.chunks(K_MAX) {
        let want = k.min(batch.len());
        hits.extend(knn_query(conn, query, want, Some(batch))?);
    }
    sort_hits(&mut hits);
    hits.truncate(k);
    Ok(hits)
}

pub fn knn(conn: &Connection, query: &[f32], k: usize) -> Result<Vec<(i64, f32)>> {
    if query.is_empty() {
        return Err(Error::Config("empty query vector".into()));
    }
    if k == 0 || !table_exists(conn)? {
        return Ok(Vec::new());
    }
    let total = usize::try_from(count(conn)?).unwrap_or(usize::MAX);
    if total == 0 {
        return Ok(Vec::new());
    }
    let k = k.min(total);
    if total <= K_MAX {
        return knn_query(conn, query, k, None);
    }
    let ids = vector_ids(conn)?;
    knn_batched(conn, query, &ids, k)
}

pub fn next_pending(conn: &Connection, skip: &HashSet<i64>) -> Result<Option<Pending>> {
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id, information, expiration FROM short_term \
          WHERE encoded_at IS NULL AND status IN ('pending', 'grouped') \
          ORDER BY created, id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let information: String = row.get(1)?;
        let expiration: Option<String> = row.get(2)?;
        if skip.contains(&id) || !clock::live(expiration.as_deref(), &now) {
            continue;
        }
        return Ok(Some(Pending { id, information }));
    }
    Ok(None)
}

pub fn claim(conn: &Connection, id: i64) -> Result<Option<Pending>> {
    let now = clock::now(conn)?;
    let row = conn
        .query_row(
            "SELECT information, expiration FROM short_term \
              WHERE id = ?1 AND encoded_at IS NULL \
                AND status IN ('pending', 'grouped')",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((information, expiration)) = row else {
        return Ok(None);
    };
    if !clock::live(expiration.as_deref(), &now) {
        return Ok(None);
    }
    Ok(Some(Pending { id, information }))
}

pub fn settle(conn: &Connection, pending: &Pending, vector: &[f32]) -> Result<bool> {
    ensure(conn, vector.len())?;
    let tx = conn.unchecked_transaction()?;
    let updated = tx.execute(
        "UPDATE short_term SET encoded_at = datetime('now') \
          WHERE id = ?1 AND encoded_at IS NULL AND information = ?2 \
            AND status IN ('pending', 'grouped') \
            AND (expiration IS NULL OR expiration > datetime('now'))",
        params![pending.id, pending.information],
    )?;
    if updated == 0 {
        tx.rollback()?;
        return Ok(false);
    }
    upsert(&tx, pending.id, vector)?;
    tx.commit()?;
    Ok(true)
}

pub fn encode_one(conn: &Connection, embedder: &dyn Embedder, id: i64) -> Result<bool> {
    let Some(pending) = claim(conn, id)? else {
        return Ok(false);
    };
    let vector = embedder.embed_one(&pending.information)?;
    settle(conn, &pending, &vector)
}

pub fn counts(conn: &Connection) -> Result<Counts> {
    if !table_exists_short_term(conn)? {
        return Ok(Counts::default());
    }
    Ok(conn.query_row(
        "SELECT count(*), \
                CAST(strftime('%s', 'now') - strftime('%s', min(created)) AS INTEGER) \
           FROM short_term \
          WHERE encoded_at IS NULL \
            AND status IN ('pending', 'grouped') \
            AND (expiration IS NULL OR expiration > datetime('now'))",
        [],
        |r| {
            Ok(Counts {
                pending: r.get(0)?,
                oldest_s: r.get(1)?,
            })
        },
    )?)
}

fn table_exists_short_term(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'short_term')",
        [],
        |r| r.get(0),
    )?)
}

/// Empty the short-term vector table. Requires the caller's transaction.
pub fn clear(tx: &Transaction) -> Result<()> {
    if !table_exists(tx)? {
        return Ok(());
    }
    tx.execute(&format!("DELETE FROM {TABLE}"), [])?;
    Ok(())
}

/// Mark every short-term row as owing a vector again. Requires the caller's
/// transaction, so the stamps and the cleared vectors land together.
pub fn reset_encoded(tx: &Transaction) -> Result<()> {
    if !table_exists_short_term(tx)? {
        return Ok(());
    }
    tx.execute(
        "UPDATE short_term SET encoded_at = NULL WHERE encoded_at IS NOT NULL",
        [],
    )?;
    Ok(())
}

/// Drop and recreate the short-term vector table at a new dimension.
///
/// # DDL exception
///
/// Like `ensure`, this runs DDL on a bare connection. Callers must update
/// `meta::DIM` first (in `store::maintain::reembed`, `index::vec::recreate`
/// does that).
pub fn recreate(conn: &Connection, dim: usize) -> Result<()> {
    if dim == 0 {
        return Err(Error::Config("embedder dim must be > 0".into()));
    }
    if let Some(existing) = index::vec::stored_dim(conn)?
        && existing != dim
    {
        return Err(Error::Config(format!(
            "vector dim changed ({existing} -> {dim}); call the `memory_reembed` tool (PLAN.md P9)"
        )));
    }
    conn.execute_batch(&format!("DROP TABLE IF EXISTS {TABLE};"))?;
    ensure(conn, dim)?;
    Ok(())
}

pub(crate) fn visible(reader: &Reader, audience: Option<&str>, pen: &str) -> bool {
    let spec = match audience {
        Some(value) => value.to_string(),
        None => audience::pen(pen),
    };
    Audience::new(&spec).is_ok_and(|audience| reader.sees(&audience))
}

pub fn short_term_semantic(
    conn: &Connection,
    embedder: &dyn Embedder,
    query: &str,
    limit: usize,
    reader: &Reader,
) -> Result<Vec<ShortTermItem>> {
    let vector = embedder.embed_query(query)?;
    short_term_semantic_with_vector(conn, &vector, limit, reader)
}

pub fn short_term_semantic_with_vector(
    conn: &Connection,
    query_vector: &[f32],
    limit: usize,
    reader: &Reader,
) -> Result<Vec<ShortTermItem>> {
    if limit == 0 || !table_exists(conn)? {
        return Ok(Vec::new());
    }
    let ids = vector_ids(conn)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let hits = knn_all(conn, query_vector, &ids)?;
    let now = clock::now(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id, information, about, facts, tags, created, expiration, status, pen, audience \
           FROM short_term \
          WHERE id = ?1 AND status IN ('pending', 'grouped')",
    )?;
    let mut items = Vec::new();
    for (id, _) in hits {
        let row = stmt
            .query_row(params![id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<String>>(9)?,
                ))
            })
            .optional()?;
        let Some((
            id,
            information,
            about,
            facts_raw,
            tags_raw,
            created,
            expiration,
            status,
            pen,
            stored_audience,
        )) = row
        else {
            continue;
        };
        if !clock::live(expiration.as_deref(), &now) {
            continue;
        }
        if !visible(reader, stored_audience.as_deref(), &pen) {
            continue;
        }
        let facts = crate::store::short_term::parse_facts(&facts_raw, &information);
        let tags = crate::store::short_term::parse_tags(&tags_raw);
        items.push(ShortTermItem {
            id,
            information,
            about,
            facts,
            tags,
            created,
            expiration,
            status,
            pen,
            provisional: true,
        });
        if items.len() >= limit {
            break;
        }
    }
    Ok(items)
}
