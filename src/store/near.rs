//! Advisory write-time neighbourhood receipt (#257).
//!
//! On a create, the store reports the visible rows whose stored vectors sit within 0.10 of the
//! document being written. This is a receipt, not a gate: it names what it matched and never
//! refuses, delays or changes the write.

use rusqlite::{OptionalExtension, params_from_iter};
use serde::Serialize;

use crate::error::Result;
use crate::index::vec::{self, Knn};
use crate::store::audience::Reader;

/// Cosine distance at or below which a stored row is reported as near.
pub const MAX_DISTANCE: f32 = 0.10;

/// Maximum number of near rows returned on a reply.
pub const LIMIT: usize = 3;

/// Candidates pulled from the index before visibility filtering. Hidden or expired rows can
/// occupy slots in the raw kNN result; a small cushion keeps them from crowding out visible rows.
const CANDIDATES: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Near {
    pub key: String,
    pub distance: f32,
    pub title: String,
}

/// One kNN over stored memory vectors, filtered to rows the reader may see.
pub fn neighbours(
    conn: &rusqlite::Connection,
    reader: &Reader,
    vector: &[f32],
    exclude_key: &str,
) -> Result<Vec<Near>> {
    if vector.is_empty() {
        return Ok(Vec::new());
    }
    let hits = vec::knn(
        conn,
        vector,
        &Knn {
            k: CANDIDATES.max(LIMIT + 1),
            max_distance: Some(MAX_DISTANCE),
        },
        Some("memory"),
    )?;
    let (predicate, binds) = reader.sql();
    let mut stmt = conn.prepare(&format!(
        "SELECT key, title FROM memory WHERE id = ?1 AND {predicate}"
    ))?;
    let mut out = Vec::with_capacity(LIMIT);
    for (id, distance) in hits {
        if out.len() >= LIMIT {
            break;
        }
        if distance > MAX_DISTANCE {
            continue;
        }
        let args: Vec<rusqlite::types::Value> = std::iter::once(id.into())
            .chain(binds.iter().cloned().map(Into::into))
            .collect();
        let row: Option<(String, String)> = stmt
            .query_row(params_from_iter(args.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((key, title)) = row else {
            continue;
        };
        if key == exclude_key {
            continue;
        }
        out.push(Near {
            key,
            distance,
            title,
        });
    }
    Ok(out)
}
