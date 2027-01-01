use rusqlite::Connection;

use crate::db::meta;
use crate::embed::{VecSpec, projection};
use crate::error::{Error, Result};
use crate::index;
use crate::store::{encode, short_term_vec};

pub const REBUILD: &str = "rebuild";

pub const EST_SECONDS_PER_DOC: f64 = 11.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    pub documents: usize,
    pub seconds: u64,
}

impl Estimate {
    pub fn of(documents: usize) -> Self {
        Self {
            documents,
            seconds: (documents as f64 * EST_SECONDS_PER_DOC).ceil() as u64,
        }
    }
}

const CHUNK_WINDOW: usize = 384;
const CHUNK_OVERLAP: usize = 48;
const CHARS_PER_TOKEN: f64 = 2.2;

pub fn estimate_chunks(rows: &[(String, String, String)]) -> usize {
    rows.iter()
        .map(|(key, title, body)| {
            let chars = key.chars().count() + title.chars().count() + body.chars().count() + 2;
            let tokens = (chars as f64 / CHARS_PER_TOKEN).ceil() as usize;
            if tokens <= CHUNK_WINDOW {
                1
            } else {
                1 + (tokens - CHUNK_WINDOW).div_ceil(CHUNK_WINDOW - CHUNK_OVERLAP)
            }
        })
        .sum()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rebuild {
    Current,
    Started {
        documents: usize,
        estimate: Estimate,
    },
    Refused {
        estimate: Estimate,
        budget: u64,
    },
}

pub fn reindex_if_stale(conn: &Connection, cfg: &crate::config::Config) -> Result<Option<usize>> {
    Ok(match reindex(conn, cfg)? {
        Rebuild::Started { documents, .. } => Some(documents),
        Rebuild::Current | Rebuild::Refused { .. } => None,
    })
}

pub fn reindex(conn: &Connection, cfg: &crate::config::Config) -> Result<Rebuild> {
    if !index::vec::projection_stale(conn)? {
        return Ok(Rebuild::Current);
    }
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT key, title, body FROM memory
              WHERE keep_until IS NULL OR keep_until > datetime('now')
              ORDER BY id",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let documents = estimate_chunks(&rows);
    let estimate = Estimate::of(documents);

    if !cfg.rebuild_allow_over_budget && documents as u64 > cfg.rebuild_max_documents {
        meta::set(
            conn,
            REBUILD,
            &format!(
                "REFUSED docs={} est_s={} budget={} at={}",
                estimate.documents,
                estimate.seconds,
                cfg.rebuild_max_documents,
                now_epoch(conn)?
            ),
        )?;
        tracing::error!(
            documents = estimate.documents,
            est_seconds = estimate.seconds,
            budget = cfg.rebuild_max_documents,
            "index: rebuild REFUSED — the estimate exceeds `rebuild_max_documents`; the index is \
             UNTOUCHED and stays STALE. Raise the budget deliberately, or roll the config back."
        );
        return Ok(Rebuild::Refused {
            estimate,
            budget: cfg.rebuild_max_documents,
        });
    }

    let started = now_epoch(conn)?;
    let tx = conn.unchecked_transaction()?;
    index::vec::clear_all(&tx)?;
    short_term_vec::clear(&tx)?;
    short_term_vec::reset_encoded(&tx)?;
    meta::set(&tx, meta::MODEL, &cfg.vec_model_id())?;
    meta::set(&tx, meta::INSTRUCTION, &cfg.instruction)?;
    meta::set(&tx, meta::PROJECTION, &projection::fingerprint())?;
    meta::set(
        &tx,
        REBUILD,
        &format!(
            "docs={} est_s={} budget={} started={started}",
            estimate.documents, estimate.seconds, cfg.rebuild_max_documents
        ),
    )?;
    for (key, title, body) in &rows {
        encode::enqueue_memory(&tx, key, title, body, encode::PRIORITY_BULK)?;
    }
    tx.commit()?;
    tracing::warn!(
        "index: projection changed — purged every vector (tombstones included) and queued {} document(s) for a full rebuild (est {}s at {}s/doc)",
        documents,
        estimate.seconds,
        EST_SECONDS_PER_DOC
    );
    Ok(Rebuild::Started {
        documents,
        estimate,
    })
}

pub fn note_rebuild_finished(conn: &Connection) -> Result<()> {
    let Some(record) = meta::get(conn, REBUILD)? else {
        return Ok(());
    };
    if record.contains("finished=") {
        return Ok(());
    }
    let Some(started) = record
        .split_whitespace()
        .find_map(|f| f.strip_prefix("started="))
        .and_then(|v| v.parse::<i64>().ok())
    else {
        return Ok(());
    };
    let now = now_epoch(conn)?;
    meta::set(
        conn,
        REBUILD,
        &format!(
            "{record} finished={now} elapsed_s={}",
            (now - started).max(0)
        ),
    )?;
    tracing::info!(
        elapsed_s = (now - started).max(0),
        "index: rebuild finished — the estimate and the actual are both on the books"
    );
    Ok(())
}

fn now_epoch(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |r| {
            r.get(0)
        })?,
    )
}

#[derive(Debug, Clone)]
pub struct Report {
    pub queued: usize,
    pub dim: usize,
    pub rebuilt: bool,
    pub model: String,
}

pub fn spec_changed(conn: &Connection, spec: &VecSpec, instruction: &str) -> Result<bool> {
    let Some(dim) = index::vec::stored_dim(conn)? else {
        return Ok(false);
    };
    if dim != spec.dim {
        return Ok(true);
    }
    if let Some(model) = meta::get(conn, meta::MODEL)?
        && model != spec.model_id
    {
        return Ok(true);
    }
    if let Some(stored) = meta::get(conn, meta::INSTRUCTION)?
        && stored != instruction
    {
        return Ok(true);
    }
    Ok(false)
}

fn record_spec(conn: &Connection, spec: &VecSpec, instruction: &str) -> Result<()> {
    if meta::get(conn, meta::MODEL)?.is_none() {
        meta::set(conn, meta::MODEL, &spec.model_id)?;
    }
    if meta::get(conn, meta::INSTRUCTION)?.is_none() {
        meta::set(conn, meta::INSTRUCTION, instruction)?;
    }
    Ok(())
}

pub fn reembed_on_spec_change(
    conn: &Connection,
    cfg: &crate::config::Config,
) -> Result<Option<Report>> {
    let spec = VecSpec::new(cfg.vec_model_id(), cfg.dim);
    if !spec_changed(conn, &spec, &cfg.instruction)? {
        record_spec(conn, &spec, &cfg.instruction)?;
        return Ok(None);
    }

    let rows = live_documents(conn)?;
    let documents = estimate_chunks(&rows);
    let estimate = Estimate::of(documents);
    let rebuilt = index::vec::stored_dim(conn)? != Some(cfg.dim);
    if !cfg.rebuild_allow_over_budget && documents as u64 > cfg.rebuild_max_documents {
        meta::set(
            conn,
            REBUILD,
            &format!(
                "REFUSED docs={} est_s={} budget={} reason=spec at={}",
                estimate.documents,
                estimate.seconds,
                cfg.rebuild_max_documents,
                now_epoch(conn)?
            ),
        )?;
        tracing::error!(
            documents = documents,
            est_seconds = estimate.seconds,
            budget = cfg.rebuild_max_documents,
            model = %cfg.model,
            dim = cfg.dim,
            "index: embedder rebuild REFUSED — raise `rebuild_max_documents` or roll the config back"
        );
        if rebuilt {
            return Err(Error::Config(format!(
                "embedder changed to {} (dim {}) but the store holds {} document(s), over \
                 rebuild_max_documents={}; the old index has dim {} and cannot answer new-dim \
                 queries, so the store REFUSES TO START (CrashLoopBackOff) with its vectors \
                 untouched. Raise rebuild_max_documents or set rebuild_allow_over_budget=true.",
                cfg.model,
                cfg.dim,
                documents,
                cfg.rebuild_max_documents,
                index::vec::stored_dim(conn)?.unwrap_or(0)
            )));
        }
        meta::set(conn, meta::PROJECTION, "REFUSED:spec")?;
        return Ok(None);
    }

    let started = now_epoch(conn)?;
    if rebuilt {
        index::vec::recreate(conn, cfg.dim)?;
        short_term_vec::recreate(conn, cfg.dim)?;
    }
    let tx = conn.unchecked_transaction()?;
    index::vec::clear_all(&tx)?;
    short_term_vec::clear(&tx)?;
    short_term_vec::reset_encoded(&tx)?;
    meta::set(&tx, meta::DIM, &cfg.dim.to_string())?;
    meta::set(&tx, meta::MODEL, &cfg.vec_model_id())?;
    meta::set(&tx, meta::INSTRUCTION, &cfg.instruction)?;
    meta::set(&tx, meta::PROJECTION, &projection::fingerprint())?;
    meta::set(
        &tx,
        REBUILD,
        &format!(
            "docs={} est_s={} budget={} reason=spec started={started}",
            estimate.documents, estimate.seconds, cfg.rebuild_max_documents
        ),
    )?;
    for (key, title, body) in &rows {
        encode::enqueue_memory(&tx, key, title, body, encode::PRIORITY_BULK)?;
    }
    tx.commit()?;
    tracing::warn!(
        documents,
        est_seconds = estimate.seconds,
        model = %cfg.model,
        dim = cfg.dim,
        "index: embedder changed — purged every vector and queued every document for a full rebuild"
    );
    Ok(Some(Report {
        queued: documents,
        dim: cfg.dim,
        rebuilt,
        model: cfg.model.clone(),
    }))
}

fn live_documents(conn: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT key, title, body FROM memory
          WHERE keep_until IS NULL OR keep_until > datetime('now')
          ORDER BY id",
    )?;
    let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(mapped.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn reembed(conn: &Connection, spec: &VecSpec, instruction: &str) -> Result<Report> {
    let dim = spec.dim;
    let rebuilt = index::vec::stored_dim(conn)? != Some(dim);
    if rebuilt {
        index::vec::recreate(conn, dim)?;
        short_term_vec::recreate(conn, dim)?;
    }

    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT key, title, body FROM memory
              WHERE keep_until IS NULL OR keep_until > datetime('now')
              ORDER BY id",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let tx = conn.unchecked_transaction()?;
    if !rebuilt {
        short_term_vec::clear(&tx)?;
    }
    short_term_vec::reset_encoded(&tx)?;
    meta::set(&tx, meta::DIM, &dim.to_string())?;
    meta::set(&tx, meta::MODEL, &spec.model_id)?;
    meta::set(&tx, meta::INSTRUCTION, instruction)?;
    meta::set(&tx, meta::PROJECTION, &projection::fingerprint())?;

    let mut queued = 0;
    for (key, title, body) in rows {
        encode::enqueue_memory(&tx, &key, &title, &body, encode::PRIORITY_BULK)?;
        queued += 1;
    }
    tx.commit()?;

    Ok(Report {
        queued,
        dim,
        rebuilt,
        model: spec.model_id.clone(),
    })
}
