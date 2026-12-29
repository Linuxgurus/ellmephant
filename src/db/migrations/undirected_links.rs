//! #523 — one-off data migration from body-token links to judged undirected edges.
//!
//! The SQL migration renames the old `memory_link` aside and creates the new table. This step
//! preflights the old edge set against the parser's active `[[key]]` tokens, converts resolved
//! pairs to canonical undirected edges (dangling tokens are reported and dropped), strips active
//! tokens from bodies with a per-row proof that only token occurrences changed, snapshots each
//! changed body, enqueues its new embedding document in the same transaction, and drops the old
//! table.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params};

use crate::db::meta;
use crate::error::{Error, Result};
use crate::store::links::{self, Kind};
use crate::store::{encode, version};

const REPORT_KEY: &str = "migration.0085.links";
const VERSION_NOTE: &str = "strip [[links]]";

struct Row {
    id: i64,
    key: String,
    title: String,
    body: String,
}

pub fn run(tx: &Connection) -> Result<()> {
    let rows = memory_rows(tx)?;
    let by_key: BTreeMap<String, i64> = rows.iter().map(|r| (r.key.clone(), r.id)).collect();

    // 1. Preflight: the parser's active prose edge set must equal the old edge table exactly.
    let mut parsed: BTreeSet<(i64, String)> = BTreeSet::new();
    for row in &rows {
        for (_, target) in links::extract_links(&row.body) {
            if target != row.key {
                parsed.insert((row.id, target));
            }
        }
    }
    let old = old_edges(tx)?;
    if parsed != old {
        let only_parsed: Vec<_> = parsed.difference(&old).take(10).collect();
        let only_table: Vec<_> = old.difference(&parsed).take(10).collect();
        return Err(Error::Config(format!(
            "migration 0085 preflight failed: parsed active [[key]] edge set ({} rows) != \
             memory_link ({} rows); only in bodies {:?}; only in table {:?}. Refusing to migrate \
             a drifted link graph.",
            parsed.len(),
            old.len(),
            only_parsed,
            only_table
        )));
    }

    // 2. Rebuild edges: canonical min/max, OR IGNORE collapses reciprocal pairs and duplicates.
    let mut dangling: Vec<(String, String)> = Vec::new();
    let mut inserted = 0usize;
    for &(from_id, ref target) in &parsed {
        let Some(&to_id) = by_key.get(target) else {
            let from_key = rows
                .iter()
                .find(|r| r.id == from_id)
                .map(|r| r.key.clone())
                .unwrap_or_default();
            dangling.push((from_key, target.clone()));
            continue;
        };
        if to_id == from_id {
            continue;
        }
        let (a_id, b_id) = if from_id < to_id {
            (from_id, to_id)
        } else {
            (to_id, from_id)
        };
        inserted += tx.execute(
            "INSERT OR IGNORE INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
             VALUES (?1, ?2, ?3, 'migration', datetime('now'))",
            params![a_id, b_id, links::LEGACY_WHY],
        )?;
    }
    let legacy_edges: i64 = tx.query_row("SELECT count(*) FROM memory_link", [], |r| r.get(0))?;
    debug_assert_eq!(legacy_edges as usize, inserted);

    // 3. Strip active prose tokens, snapshot, update and enqueue exactly the changed rows.
    let mut bodies_stripped = 0usize;
    let mut tokens_replaced = 0usize;
    let mut encode_enqueued = 0usize;
    for row in &rows {
        let (next, replaced) = links::strip_active_tokens(&row.body);
        if replaced == 0 {
            continue;
        }
        if !links::verify_strip(&row.body, &next) {
            return Err(Error::Config(format!(
                "migration 0085 masked-identity proof failed for {}: stripping changed more than \
                 the active token occurrences",
                row.key
            )));
        }
        version::snapshot(tx, Kind::Memory, row.id, &row.key, Some(VERSION_NOTE))?;
        tx.execute(
            "UPDATE memory SET body = ?2, updated = datetime('now') WHERE id = ?1",
            params![row.id, next],
        )?;
        encode::enqueue_memory(tx, &row.key, &row.title, &next, encode::PRIORITY_LIVE)?;
        bodies_stripped += 1;
        tokens_replaced += replaced;
        encode_enqueued += 1;
    }

    // 4. Drop the old directed table (index went with it).
    tx.execute("DROP TABLE memory_link_old", [])?;

    let report = serde_json::json!({
        "legacy_edges": legacy_edges,
        "judged_edges": 0,
        "preflight_edges": parsed.len(),
        "reciprocal_collapsed": parsed.len().saturating_sub(legacy_edges as usize)
            .saturating_sub(dangling.len()),
        "dangling_tokens_dropped": dangling.len(),
        "dangling": dangling.iter().map(|(f, t)| serde_json::json!({"from": f, "to": t}))
            .collect::<Vec<_>>(),
        "bodies_stripped": bodies_stripped,
        "tokens_replaced": tokens_replaced,
        "encode_enqueued": encode_enqueued,
    });
    meta::set(tx, REPORT_KEY, &report.to_string())?;
    tracing::info!(
        legacy_edges,
        judged_edges = 0,
        dangling = dangling.len(),
        bodies_stripped,
        encode_enqueued,
        "migration 0085: undirected judged links"
    );
    Ok(())
}

fn memory_rows(tx: &Connection) -> Result<Vec<Row>> {
    let mut stmt = tx.prepare("SELECT id, key, title, body FROM memory ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok(Row {
            id: r.get(0)?,
            key: r.get(1)?,
            title: r.get(2)?,
            body: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn old_edges(tx: &Connection) -> Result<BTreeSet<(i64, String)>> {
    let mut stmt = tx.prepare("SELECT from_id, to_key, to_type, rel FROM memory_link_old")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = BTreeSet::new();
    for row in rows {
        let (from_id, to_key, to_type, rel) = row?;
        if to_type != "memory" || rel != "see" {
            return Err(Error::Config(format!(
                "migration 0085 preflight failed: memory_link carries unsupported edge \
                 to_type={to_type:?} rel={rel:?}"
            )));
        }
        out.insert((from_id, to_key));
    }
    Ok(out)
}
