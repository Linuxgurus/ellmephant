use rusqlite::{Connection, OptionalExtension, params};

use crate::embed::{Embedder, l2_normalize, projection};
use crate::error::{Error, Result};
use crate::index;
use crate::store::links::Kind;

pub const PRIORITY_LIVE: i32 = 3;

pub const PRIORITY_BULK: i32 = 5;

pub const SCHEMA: i32 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub keyslug: String,
    pub content: String,
    pub priority: i32,
}

pub fn enqueue(conn: &Connection, keyslug: &str, content: &str, priority: i32) -> Result<()> {
    if !is_embeddable(keyslug) {
        tracing::debug!(
            keyslug,
            "encode: this kind owes no vector by design — not queued"
        );
        return Ok(());
    }
    conn.execute(
        "INSERT INTO encode_queue (keyslug, content, priority) VALUES (?1, ?2, ?3)
         ON CONFLICT(keyslug) DO UPDATE SET
             content   = excluded.content,
             priority  = min(priority, excluded.priority),
             -- AGE MEANS \"the last time this document was ASKED for\", not \"first enqueued\": a
             -- re-request refreshes it. But a re-request carrying IDENTICAL text moves nothing, so it
             -- must not send the row to the back of its class either.
             queued_at = CASE WHEN content = excluded.content THEN queued_at ELSE datetime('now') END",
        params![keyslug, content, priority],
    )?;
    Ok(())
}

pub fn enqueue_memory(
    conn: &Connection,
    key: &str,
    title: &str,
    body: &str,
    priority: i32,
) -> Result<()> {
    let content = projection::embed_document(key, title, body);
    enqueue(conn, &Kind::Memory.keyslug(key), &content, priority)
}

pub fn next(conn: &Connection, skip: &std::collections::HashSet<String>) -> Result<Option<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT keyslug, content, priority FROM encode_queue
          ORDER BY priority, queued_at",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = Entry {
            keyslug: row.get(0)?,
            content: row.get(1)?,
            priority: row.get(2)?,
        };
        if !skip.contains(&entry.keyslug) {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

pub fn forget(conn: &Connection, keyslug: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM encode_queue WHERE keyslug = ?1",
        params![keyslug],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Claim {
    keyslug: String,
    id: i64,
    key: String,
    title: String,
    body: String,
    doc: String,
    claimed_content: String,
}

impl Claim {
    pub fn doc(&self) -> &str {
        &self.doc
    }

    pub fn keyslug(&self) -> &str {
        &self.keyslug
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn body(&self) -> &str {
        &self.body
    }
}

pub fn claim(conn: &Connection, keyslug: &str) -> Result<Option<Claim>> {
    let content: Option<String> = conn
        .query_row(
            "SELECT content FROM encode_queue WHERE keyslug = ?1",
            params![keyslug],
            |r| r.get(0),
        )
        .optional()?;
    let Some(claimed_content) = content else {
        return Ok(None);
    };
    let Some((kind, key)) = Kind::from_keyslug(keyslug) else {
        forget(conn, keyslug)?;
        return Ok(None);
    };
    let row: Option<(i64, String, String)> = match kind {
        Kind::Memory => conn
            .query_row(
                "SELECT id, title, body FROM memory WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?,
    };
    let Some((id, title, body)) = row else {
        forget(conn, keyslug)?;
        return Ok(None);
    };
    Ok(Some(Claim {
        keyslug: keyslug.to_string(),
        id,
        key: key.to_string(),
        title,
        body,
        doc: claimed_content.clone(),
        claimed_content,
    }))
}

pub fn claim_batch(
    conn: &Connection,
    skip: &std::collections::HashSet<String>,
    limit: usize,
) -> Result<Vec<Claim>> {
    let mut seen = skip.clone();
    let mut claims = Vec::with_capacity(limit);
    while claims.len() < limit {
        let Some(entry) = next(conn, &seen)? else {
            break;
        };
        seen.insert(entry.keyslug.clone());
        if let Some(claim) = claim(conn, &entry.keyslug)? {
            claims.push(claim);
        }
    }
    Ok(claims)
}

pub fn settle_encoded(conn: &Connection, claim: &Claim, vector: &[f32]) -> Result<()> {
    settle_chunks(
        conn,
        claim,
        std::slice::from_ref(&claim.doc),
        &[vector.to_vec()],
    )
}

pub fn settle_chunks(
    conn: &Connection,
    claim: &Claim,
    chunks: &[String],
    vectors: &[Vec<f32>],
) -> Result<()> {
    if vectors.is_empty() || vectors.len() != chunks.len() {
        return Err(Error::Config("chunk vectors must match chunks".into()));
    }
    if index::vec::projection_stale(conn)? {
        return Err(Error::Config(
            "the vector index is STALE and its rebuild did not run or was refused — refusing to write \
             a vector that would mix models. Raise `rebuild_max_documents`, roll the config back, or \
             run `memory_reembed`."
                .into(),
        ));
    }
    let dim = vectors[0].len();
    if vectors.iter().any(|v| v.len() != dim) {
        return Err(Error::Config(
            "chunk vectors have different dimensions".into(),
        ));
    }
    index::vec::ensure(conn, dim)?;
    let averaged = if vectors.len() == 1 {
        vectors[0].clone()
    } else {
        let mut sum = vec![0.0f32; dim];
        let mut total = 0.0f32;
        for (chunk, vector) in chunks.iter().zip(vectors) {
            let weight = chunk.chars().count().max(1) as f32;
            for (acc, value) in sum.iter_mut().zip(vector) {
                *acc += value * weight;
            }
            total += weight;
        }
        if total > 0.0 {
            for value in &mut sum {
                *value /= total;
            }
        }
        l2_normalize(&mut sum);
        sum
    };
    let tx = conn.unchecked_transaction()?;
    let (kind, key) = Kind::from_keyslug(&claim.keyslug).ok_or_else(|| {
        Error::Config(format!(
            "claim has an unaddressable keyslug: {}",
            claim.keyslug
        ))
    })?;
    index::vec::upsert(&tx, claim.id, kind.as_str(), key, &averaged)?;
    index::vec::upsert_chunks(&tx, claim.id, kind.as_str(), key, vectors)?;
    settle(&tx, &claim.keyslug, &claim.claimed_content)?;
    tx.commit()?;
    Ok(())
}

pub fn encode_one(conn: &Connection, embedder: &dyn Embedder, keyslug: &str) -> Result<bool> {
    let Some(claimed) = claim(conn, keyslug)? else {
        return Ok(false);
    };
    let chunks = embedder.chunk_document(claimed.key(), claimed.title(), claimed.body())?;
    let vectors = embedder.embed(&chunks)?;
    settle_chunks(conn, &claimed, &chunks, &vectors)?;
    Ok(true)
}

fn settle(conn: &Connection, keyslug: &str, claimed_content: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM encode_queue WHERE keyslug = ?1 AND content = ?2",
        params![keyslug, claimed_content],
    )?;
    Ok(())
}

pub fn drain(conn: &Connection, embedder: &dyn Embedder, limit: usize) -> Result<usize> {
    let mut done = 0;
    let mut failed: std::collections::HashSet<String> = std::collections::HashSet::new();
    while done < limit {
        let claims = claim_batch(conn, &failed, limit - done)?;
        if claims.is_empty() {
            break;
        }
        done += claims.len();
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(claims.len());
        let mut texts: Vec<String> = Vec::new();
        let mut chunk_error = false;
        for claim in &claims {
            match embedder.chunk_document(claim.key(), claim.title(), claim.body()) {
                Ok(chunks) => {
                    let start = texts.len();
                    texts.extend(chunks);
                    ranges.push((start, texts.len()));
                }
                Err(err) => {
                    chunk_error = true;
                    failed.insert(claim.keyslug().to_string());
                    tracing::warn!(keyslug = %claim.keyslug(), error = %err, "encode: chunk failed, entry kept");
                }
            }
        }
        if chunk_error {
            continue;
        }
        match embedder.embed(&texts) {
            Ok(vectors) if vectors.len() == texts.len() => {
                for (claim, (start, end)) in claims.iter().zip(ranges) {
                    let chunks = &texts[start..end];
                    let chunk_vectors = &vectors[start..end];
                    if let Err(err) = settle_chunks(conn, claim, chunks, chunk_vectors) {
                        failed.insert(claim.keyslug().to_string());
                        tracing::warn!(
                            keyslug = %claim.keyslug(),
                            error = %err,
                            "encode: settle failed, entry kept"
                        );
                    }
                }
            }
            Ok(_) | Err(_) => {
                for (claim, (start, end)) in claims.iter().zip(ranges) {
                    let chunks = &texts[start..end];
                    match embedder.embed(chunks) {
                        Ok(chunk_vectors) => {
                            if let Err(err) = settle_chunks(conn, claim, chunks, &chunk_vectors) {
                                failed.insert(claim.keyslug().to_string());
                                tracing::warn!(
                                    keyslug = %claim.keyslug(),
                                    error = %err,
                                    "encode: settle failed, entry kept"
                                );
                            }
                        }
                        Err(err) => {
                            failed.insert(claim.keyslug().to_string());
                            tracing::warn!(
                                keyslug = %claim.keyslug(),
                                error = %err,
                                "encode: embed failed, entry kept"
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(done)
}

pub fn missing(conn: &Connection) -> Result<Vec<(String, String)>> {
    let indexed: std::collections::HashSet<i64> = index::vec::ids(conn)?.into_iter().collect();
    let mut stmt = conn.prepare(
        "SELECT id, key, title, body FROM memory
          WHERE keep_until IS NULL OR keep_until > datetime('now')
          ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let missing: Vec<(String, String)> = rows
        .into_iter()
        .filter(|(id, ..)| !indexed.contains(id))
        .map(|(_, key, title, body)| {
            (
                Kind::Memory.keyslug(&key),
                projection::embed_document(&key, &title, &body),
            )
        })
        .collect();
    Ok(missing)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub pending: i64,
    pub failed: i64,
    pub oldest_s: Option<i64>,
}

pub fn is_embeddable(keyslug: &str) -> bool {
    match Kind::from_keyslug(keyslug) {
        Some((kind, _)) => kind.is_embeddable(),
        None => true,
    }
}

pub fn owed(conn: &Connection) -> Result<i64> {
    let mut stmt = conn.prepare("SELECT keyslug FROM encode_queue")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows
        .filter_map(|r| r.ok())
        .filter(|slug| is_embeddable(slug))
        .count() as i64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    pub stale: bool,
    pub owed: i64,
    pub recorded: bool,
}

impl Projection {
    pub fn verdict(&self, vectors: i64, documents: i64) -> String {
        if self.stale {
            "STALE — run `reembed`".to_string()
        } else if self.owed > 0 {
            format!(
                "REBUILDING — {vectors} of {documents} document(s) indexed, {} queued",
                self.owed
            )
        } else if self.recorded {
            "current".to_string()
        } else {
            "unrecorded".to_string()
        }
    }
}

pub fn projection(conn: &Connection) -> Result<Projection> {
    Ok(Projection {
        stale: index::vec::projection_stale(conn)?,
        owed: owed(conn)?,
        recorded: crate::db::meta::get(conn, crate::db::meta::PROJECTION)?.is_some(),
    })
}

pub fn counts(conn: &Connection) -> Result<Counts> {
    Ok(conn.query_row(
        "SELECT count(*),
                CAST(strftime('%s', 'now') - strftime('%s', min(queued_at)) AS INTEGER)
           FROM encode_queue",
        [],
        |r| {
            Ok(Counts {
                pending: r.get(0)?,
                failed: 0,
                oldest_s: r.get(1)?,
            })
        },
    )?)
}

pub fn pending(conn: &Connection) -> Result<i64> {
    Ok(counts(conn)?.pending)
}

#[cfg(test)]
mod tests;
