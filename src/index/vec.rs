//! The chunk vector index (`memory_chunk_vec`).
//!
//! One `vec0` row per chunk of a memory, plus `memory_chunk` mapping chunk vector ids back to
//! memories. There is no document-level vector table: search and dupes work on chunks directly,
//! and old versions / deleted memories are lexical-only (history_fts).
//!
//! Reads (`stored_dim`, `chunk_count`, `chunk_vectors`, `knn_chunks`, `projection_stale`) take a
//! plain `&Connection`. Writes (`upsert_chunks`, `delete_chunks`, `clear`, `clear_all`) take a
//! `&rusqlite::Transaction` so they land atomically with the SQLite rows they describe.
//! `ensure` / `recreate` are DDL and run on the bare connection.

use std::sync::Once;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::db::meta;
use crate::embed::projection;
use crate::error::{Error, Result};

pub const CHUNK_TABLE: &str = "memory_chunk_vec";

pub const CHUNK_STRIDE: i64 = 1000;

const LEGACY_TABLE: &str = "memory_vec";

pub fn register_extension() {
    type EntryPoint = unsafe extern "C" fn(
        *mut rusqlite::ffi::sqlite3,
        *mut *mut std::os::raw::c_char,
        *const rusqlite::ffi::sqlite3_api_routines,
    ) -> std::os::raw::c_int;

    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| unsafe {
        let init =
            std::mem::transmute::<*const (), EntryPoint>(sqlite_vec::sqlite3_vec_init as *const ());
        rusqlite::ffi::sqlite3_auto_extension(Some(init));
    });
}

#[derive(Debug, Clone, Copy)]
pub struct Knn {
    pub k: usize,
    pub max_distance: Option<f32>,
}

pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_ne_bytes()).collect()
}

pub fn from_blob(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_ne_bytes(*c))
        .collect()
}

pub fn stored_dim(conn: &Connection) -> Result<Option<usize>> {
    Ok(meta::get(conn, meta::DIM)?.and_then(|v| v.parse().ok()))
}

fn create_sql(dim: usize) -> String {
    format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {CHUNK_TABLE} USING vec0(\
         vector_id INTEGER PRIMARY KEY, \
         embedding float[{dim}] distance_metric=cosine, \
         type text PARTITION KEY, \
         +key TEXT)",
    )
}

fn chunk_map_sql() -> &'static str {
    "CREATE TABLE IF NOT EXISTS memory_chunk (
       vector_id INTEGER PRIMARY KEY,
       memory_id INTEGER NOT NULL,
       chunk_index INTEGER NOT NULL,
       UNIQUE(memory_id, chunk_index)
     );
     CREATE INDEX IF NOT EXISTS idx_memory_chunk_memory ON memory_chunk(memory_id);"
}

/// Create the chunk vector table and record the embedding dimension.
///
/// DDL exception: `vec0` virtual tables cannot be created or dropped inside a caller's transaction
/// on some SQLite builds, so this runs on the bare connection. Idempotent (`IF NOT EXISTS`).
pub fn ensure(conn: &Connection, dim: usize) -> Result<()> {
    if dim == 0 {
        return Err(Error::Config("embedder dim must be > 0".into()));
    }
    match stored_dim(conn)? {
        Some(existing) if existing != dim => {
            return Err(Error::Config(format!(
                "vector dim changed ({existing} -> {dim}); call the `memory_reembed` tool (PLAN.md P9)"
            )));
        }
        Some(_) => {}
        None => meta::set(conn, meta::DIM, &dim.to_string())?,
    }
    if meta::get(conn, meta::PROJECTION)?.is_none() && chunk_count(conn)? == 0 {
        meta::set(conn, meta::PROJECTION, &projection::fingerprint())?;
    }
    conn.execute_batch(&create_sql(dim))?;
    conn.execute_batch(chunk_map_sql())?;
    migrate_legacy(conn)?;
    Ok(())
}

fn migrate_legacy(conn: &Connection) -> Result<()> {
    if !named_table_exists(conn, LEGACY_TABLE)? {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "INSERT INTO {CHUNK_TABLE}(vector_id, embedding, type, key)
           SELECT m.id * {CHUNK_STRIDE}, v.embedding, 'memory', m.key
             FROM {LEGACY_TABLE} v JOIN memory m ON m.id = v.memory_id
            WHERE NOT EXISTS (SELECT 1 FROM memory_chunk c WHERE c.memory_id = m.id);"
    ))?;
    tx.execute_batch(&format!(
        "INSERT INTO memory_chunk(vector_id, memory_id, chunk_index)
           SELECT m.id * {CHUNK_STRIDE}, m.id, 0
             FROM {LEGACY_TABLE} v JOIN memory m ON m.id = v.memory_id
            WHERE NOT EXISTS (SELECT 1 FROM memory_chunk c WHERE c.memory_id = m.id);"
    ))?;
    tx.execute_batch(&format!("DROP TABLE {LEGACY_TABLE};"))?;
    tx.commit()?;
    tracing::info!(
        "index: copied every vector out of {LEGACY_TABLE} into {CHUNK_TABLE} as one chunk"
    );
    Ok(())
}

pub fn projection_stale(conn: &Connection) -> Result<bool> {
    match meta::get(conn, meta::PROJECTION)? {
        Some(stored) => Ok(stored != projection::fingerprint()),
        None => Ok(named_table_exists(conn, CHUNK_TABLE)? && chunk_count(conn)? > 0),
    }
}

fn named_table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Drop and rebuild the chunk vector table at a new dimension. DDL exception like [`ensure`].
pub fn recreate(conn: &Connection, dim: usize) -> Result<()> {
    if dim == 0 {
        return Err(Error::Config("embedder dim must be > 0".into()));
    }
    conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS {CHUNK_TABLE}; CREATE TABLE IF NOT EXISTS memory_chunk (
           vector_id INTEGER PRIMARY KEY,
           memory_id INTEGER NOT NULL,
           chunk_index INTEGER NOT NULL,
           UNIQUE(memory_id, chunk_index)
         );
         CREATE INDEX IF NOT EXISTS idx_memory_chunk_memory ON memory_chunk(memory_id);
         DELETE FROM memory_chunk;"
    ))?;
    meta::set(conn, meta::DIM, &dim.to_string())?;
    conn.execute_batch(&create_sql(dim))?;
    Ok(())
}

/// Empty the chunk index. Requires the caller's transaction (used by transactional rebuild).
pub fn clear(tx: &Transaction) -> Result<()> {
    tx.execute(&format!("DELETE FROM {CHUNK_TABLE}"), [])?;
    tx.execute("DELETE FROM memory_chunk", [])?;
    Ok(())
}

/// Empty the chunk index including any tombstones (none since #549, kept name for callers).
pub fn clear_all(tx: &Transaction) -> Result<()> {
    clear(tx)
}

pub fn chunk_count(conn: &Connection) -> Result<i64> {
    if !named_table_exists(conn, CHUNK_TABLE)? {
        return Ok(0);
    }
    Ok(
        conn.query_row(&format!("SELECT count(*) FROM {CHUNK_TABLE}"), [], |r| {
            r.get(0)
        })?,
    )
}

pub fn chunk_memories(conn: &Connection) -> Result<i64> {
    if !named_table_exists(conn, "memory_chunk")? {
        return Ok(0);
    }
    Ok(conn.query_row(
        "SELECT count(DISTINCT memory_id) FROM memory_chunk",
        [],
        |r| r.get(0),
    )?)
}

pub fn chunk_memory_ids(conn: &Connection) -> Result<Vec<i64>> {
    if !named_table_exists(conn, "memory_chunk")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT DISTINCT memory_id FROM memory_chunk")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

pub fn delete_chunks(tx: &Transaction, memory_id: i64) -> Result<()> {
    if !named_table_exists(tx, "memory_chunk")? {
        return Ok(());
    }
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT vector_id FROM memory_chunk WHERE memory_id = ?1")?;
        stmt.query_map([memory_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    if named_table_exists(tx, CHUNK_TABLE)? {
        for id in &ids {
            tx.execute(
                &format!("DELETE FROM {CHUNK_TABLE} WHERE vector_id = ?1"),
                params![id],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM memory_chunk WHERE memory_id = ?1",
        params![memory_id],
    )?;
    Ok(())
}

pub fn upsert_chunks(
    tx: &Transaction,
    memory_id: i64,
    kind: &str,
    key: &str,
    vectors: &[Vec<f32>],
) -> Result<()> {
    if vectors.is_empty() {
        return Err(Error::Config("refusing to store an empty chunk set".into()));
    }
    if vectors.len() as i64 >= CHUNK_STRIDE {
        return Err(Error::Config("too many chunks for one memory".into()));
    }
    delete_chunks(tx, memory_id)?;
    for (index, vector) in vectors.iter().enumerate() {
        if vector.is_empty() {
            return Err(Error::Config("refusing to store an empty vector".into()));
        }
        let vector_id = memory_id * CHUNK_STRIDE + index as i64;
        tx.execute(
            &format!(
                "INSERT INTO {CHUNK_TABLE}(vector_id, embedding, type, key) VALUES (?1, ?2, ?3, ?4)"
            ),
            params![vector_id, to_blob(vector), kind, key],
        )?;
        tx.execute(
            "INSERT INTO memory_chunk(vector_id, memory_id, chunk_index) VALUES (?1, ?2, ?3)",
            params![vector_id, memory_id, index as i64],
        )?;
    }
    Ok(())
}

pub fn chunk_vector(conn: &Connection, vector_id: i64) -> Result<Option<Vec<f32>>> {
    if !named_table_exists(conn, CHUNK_TABLE)? {
        return Ok(None);
    }
    let blob: Option<Vec<u8>> = conn
        .query_row(
            &format!("SELECT embedding FROM {CHUNK_TABLE} WHERE vector_id = ?1"),
            params![vector_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(blob.map(|b| from_blob(&b)))
}

/// All chunks as `(memory_id, vector)` ordered by memory and chunk index.
pub fn chunk_vectors(conn: &Connection) -> Result<Vec<(i64, Vec<f32>)>> {
    if !named_table_exists(conn, CHUNK_TABLE)? || !named_table_exists(conn, "memory_chunk")? {
        return Ok(Vec::new());
    }
    let pairs: Vec<(i64, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT memory_id, vector_id FROM memory_chunk ORDER BY memory_id, chunk_index",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut out = Vec::with_capacity(pairs.len());
    for (memory_id, vector_id) in pairs {
        if let Some(v) = chunk_vector(conn, vector_id)? {
            out.push((memory_id, v));
        }
    }
    Ok(out)
}

fn knn_chunks_raw(
    conn: &Connection,
    query: &[f32],
    hint: &Knn,
    kind: Option<&str>,
) -> Result<Vec<(i64, f32)>> {
    if query.is_empty() {
        return Err(Error::Config("empty query vector".into()));
    }
    if !named_table_exists(conn, CHUNK_TABLE)? {
        return Ok(Vec::new());
    }
    let k = i64::try_from(hint.k).map_err(|_| Error::Config("k too large".into()))?;
    let sql = match kind {
        Some(_) => format!(
            "SELECT vector_id, distance FROM {CHUNK_TABLE} \
             WHERE embedding MATCH ?1 AND k = ?2 AND type = ?3 ORDER BY distance"
        ),
        None => format!(
            "SELECT vector_id, distance FROM {CHUNK_TABLE} \
             WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance"
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = match kind {
        Some(kind) => stmt.query(params![to_blob(query), k, kind])?,
        None => stmt.query(params![to_blob(query), k])?,
    };
    let mut out: Vec<(i64, f32)> = Vec::new();
    while let Some(row) = rows.next()? {
        let chunk_id: i64 = row.get(0)?;
        let distance: f32 = row.get(1)?;
        if hint.max_distance.is_some_and(|max| distance > max) {
            continue;
        }
        out.push((chunk_id, distance));
    }
    Ok(out)
}

/// Collapse chunk hits to memories by best (minimum) chunk distance, preserving first-seen order.
pub fn knn_chunks(
    conn: &Connection,
    query: &[f32],
    hint: &Knn,
    kind: Option<&str>,
) -> Result<Vec<(i64, f32)>> {
    let raw = knn_chunks_raw(conn, query, hint, kind)?;
    let mut best: std::collections::HashMap<i64, f32> = std::collections::HashMap::new();
    let mut out: Vec<(i64, f32)> = Vec::new();
    for (chunk_id, distance) in raw {
        let memory_id = chunk_id / CHUNK_STRIDE;
        if let Some(existing) = best.get_mut(&memory_id) {
            if distance < *existing {
                *existing = distance;
                if let Some(slot) = out.iter_mut().find(|(id, _)| *id == memory_id) {
                    slot.1 = distance;
                }
            }
            continue;
        }
        best.insert(memory_id, distance);
        out.push((memory_id, distance));
    }
    Ok(out)
}

/// Every raw chunk hit as `(memory_id, distance)`, without collapsing chunks of one memory.
pub fn knn_chunks_each(
    conn: &Connection,
    query: &[f32],
    hint: &Knn,
    kind: Option<&str>,
) -> Result<Vec<(i64, f32)>> {
    Ok(knn_chunks_raw(conn, query, hint, kind)?
        .into_iter()
        .map(|(chunk_id, distance)| (chunk_id / CHUNK_STRIDE, distance))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        register_extension();
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch("CREATE TABLE meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);")
            .expect("meta");
        conn
    }

    fn tx(conn: &Connection) -> Transaction<'_> {
        conn.unchecked_transaction().expect("tx")
    }

    #[test]
    fn blob_round_trips() {
        let v = vec![0.0f32, 1.5, -2.25, 1e-3];
        assert_eq!(from_blob(&to_blob(&v)), v);
        assert_eq!(to_blob(&[0.0f32; 8]).len(), 32);
    }

    #[test]
    fn extension_registers_and_reports_a_version() {
        let conn = conn();
        let version: String = conn
            .query_row("SELECT vec_version()", [], |r| r.get(0))
            .expect("vec_version()");
        assert!(version.starts_with('v'), "unexpected version {version:?}");
    }

    #[test]
    fn ensure_round_trips_chunks() {
        let conn = conn();
        ensure(&conn, 3).unwrap();
        let wt = tx(&conn);
        upsert_chunks(
            &wt,
            1,
            "memory",
            "k",
            &[vec![1.0, 2.0, 3.0], vec![0.0, 1.0, 0.0]],
        )
        .unwrap();
        wt.commit().unwrap();
        assert_eq!(chunk_count(&conn).unwrap(), 2);
        assert_eq!(chunk_memories(&conn).unwrap(), 1);
        assert_eq!(
            chunk_vector(&conn, CHUNK_STRIDE).unwrap(),
            Some(vec![1.0, 2.0, 3.0])
        );

        let wt = tx(&conn);
        upsert_chunks(&wt, 1, "memory", "k", &[vec![4.0, 5.0, 6.0]]).unwrap();
        wt.commit().unwrap();
        assert_eq!(chunk_count(&conn).unwrap(), 1);

        let wt = tx(&conn);
        delete_chunks(&wt, 1).unwrap();
        wt.commit().unwrap();
        assert_eq!(chunk_count(&conn).unwrap(), 0);
    }

    #[test]
    fn ensure_rejects_a_dimension_change() {
        let conn = conn();
        ensure(&conn, 4).unwrap();
        ensure(&conn, 4).unwrap();
        let err = ensure(&conn, 8).unwrap_err();
        assert!(format!("{err}").contains("dim changed"));
    }

    #[test]
    fn recreate_switches_dimension_and_clears() {
        let conn = conn();
        ensure(&conn, 2).unwrap();
        let wt = tx(&conn);
        upsert_chunks(&wt, 1, "memory", "k", &[vec![1.0, 0.0]]).unwrap();
        wt.commit().unwrap();

        recreate(&conn, 4).unwrap();
        assert_eq!(stored_dim(&conn).unwrap(), Some(4));
        assert_eq!(chunk_count(&conn).unwrap(), 0, "rebuild starts empty");
        let wt = tx(&conn);
        upsert_chunks(&wt, 1, "memory", "k", &[vec![1.0, 0.0, 0.0, 0.0]]).unwrap();
        wt.commit().unwrap();
        assert_eq!(chunk_count(&conn).unwrap(), 1);

        let wt = tx(&conn);
        clear(&wt).unwrap();
        wt.commit().unwrap();
        assert_eq!(chunk_count(&conn).unwrap(), 0);
    }

    #[test]
    fn from_blob_ignores_a_trailing_partial_element() {
        let mut bytes = to_blob(&[1.0f32, 2.0]);
        bytes.push(0x7f);
        assert_eq!(from_blob(&bytes), vec![1.0f32, 2.0]);
    }

    #[test]
    fn zero_dim_is_rejected_by_ensure_and_recreate() {
        let conn = conn();
        assert!(ensure(&conn, 0).is_err());
        assert!(recreate(&conn, 0).is_err());
    }

    #[test]
    fn upsert_rejects_an_empty_vector() {
        let conn = conn();
        ensure(&conn, 2).unwrap();
        let wt = tx(&conn);
        assert!(upsert_chunks(&wt, 1, "memory", "k", &[]).is_err());
        assert!(upsert_chunks(&wt, 1, "memory", "k", &[vec![]]).is_err());
    }

    #[test]
    fn knn_rejects_an_empty_query() {
        let conn = conn();
        ensure(&conn, 2).unwrap();
        let hint = Knn {
            k: 1,
            max_distance: None,
        };
        assert!(knn_chunks(&conn, &[], &hint, Some("memory")).is_err());
    }

    #[test]
    fn knn_returns_nearest_first_and_collapses_chunks() {
        let conn = conn();
        ensure(&conn, 2).unwrap();
        let wt = tx(&conn);
        upsert_chunks(&wt, 1, "memory", "k1", &[vec![1.0, 0.0], vec![0.0, 1.0]]).unwrap();
        upsert_chunks(&wt, 2, "memory", "k2", &[vec![0.0, 1.0]]).unwrap();
        wt.commit().unwrap();

        let hint = Knn {
            k: 4,
            max_distance: None,
        };
        let hits = knn_chunks(&conn, &[1.0, 0.0], &hint, Some("memory")).unwrap();
        assert_eq!(hits[0].0, 1, "exact match should rank first");
        assert!(hits[0].1 <= hits[1].1);
        assert_eq!(hits.len(), 2, "chunks collapse to memories");
    }

    #[test]
    fn a_vector_without_a_fingerprint_is_stale() {
        let empty = conn();
        ensure(&empty, 2).unwrap();
        empty
            .execute("DELETE FROM meta WHERE k = ?1", params![meta::PROJECTION])
            .unwrap();
        assert!(!projection_stale(&empty).unwrap());

        let conn = conn();
        ensure(&conn, 2).unwrap();
        let wt = tx(&conn);
        upsert_chunks(&wt, 1, "memory", "k", &[vec![1.0, 0.0]]).unwrap();
        wt.commit().unwrap();
        conn.execute("DELETE FROM meta WHERE k = ?1", params![meta::PROJECTION])
            .unwrap();
        assert!(projection_stale(&conn).unwrap());
    }

    #[test]
    fn projection_fingerprint_is_recorded_and_a_mismatch_reads_stale() {
        let conn = conn();
        ensure(&conn, 2).unwrap();
        assert!(
            !projection_stale(&conn).unwrap(),
            "the first `ensure` records the current projection as the baseline"
        );

        meta::set(&conn, meta::PROJECTION, "0000deadbeef").unwrap();
        assert!(projection_stale(&conn).unwrap());

        ensure(&conn, 2).unwrap();
        assert!(
            projection_stale(&conn).unwrap(),
            "ensure never overwrites a recorded fingerprint"
        );
    }
}
