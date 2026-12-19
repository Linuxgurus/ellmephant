use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::audience::Reader;
use crate::store::stats;

pub const SCOPE: &str = "visible";

pub const SCOPE_NOTE: &str = "No store total is reported: every count and share is computed through the caller's own Reader (shape (a), soma/ellmephant#218). Rows outside the caller's audience are absent, not counted; a total is withheld by decision, not by accident.";

pub const LOG_CLASS_PREFIXES: &[&str] = &[
    "alerts-",
    "hygiene-",
    "recess-",
    "maintenance-",
    "pr-watch-",
    "dispatch-",
    "offsite-",
    "cluster-watch-",
];

pub const BODY_CHARS_DEFINITION: &str = "body_chars is the sum of `length(body)` over VISIBLE memories — the rows this caller's Reader may see. No store-wide total is reported (shape (a)); a row outside the caller's audience is absent, not counted.";

pub const LOG_SHARE_DEFINITION: &str = "log_share is `log_chars / body_chars` over VISIBLE rows, as a percentage; `log_chars` sums the bodies of rows whose key begins, case-sensitively, with one of eight operational-log prefixes: alerts-, hygiene-, recess-, maintenance-, pr-watch-, dispatch-, offsite-, cluster-watch-.";

pub const DUP_PAIRS_DEFINITION: &str = "dup_pairs is what `memory_dupes` counts, not a number this call computes: VISIBLE pairs at or below the default cosine distance (0.05) whose `memory_dupes` class is `duplicate`; series, artifact and distinct pairs are excluded. Candidate pairs come from each row's 3 nearest neighbours (memory_dupes' NEIGHBOURS cap, k = 4 including self), not from an all-pairs search, so a mutual cluster of five or more near-identical rows can be undercounted. dup_pairs_min_distance is the smallest distance among those duplicate pairs, or null when there are none.";

pub const WOVEN_DEFINITION: &str = "woven is the percentage of VISIBLE rows with at least one `memory_link` edge in EITHER direction, where an edge counts only when both ends are visible; woven_inbound counts rows named as a memory target (`to_type = 'memory'`), woven_outbound counts rows that name a visible memory target (`to_type = 'memory'`). A row with both counts once in `woven`.";

/// The `woven` predicate: VISIBLE rows with at least one `memory_link` edge in EITHER direction
/// counting only when both ends are visible. Shared with `memory_stats` so the
/// `linked - woven` delta is computed from the same clause the two tools print.
pub const WOVEN_PREDICATE: &str = "m.id IN (SELECT l.from_id FROM memory_link l WHERE l.to_type = 'memory' \
                    AND l.to_key IN (SELECT t.key FROM memory t WHERE {pred})) \
         OR m.key IN (SELECT l.to_key FROM memory_link l WHERE l.to_type = 'memory' \
                    AND l.from_id IN (SELECT id FROM memory WHERE {pred}))";

/// The number of VISIBLE rows `woven` counts (the numerator behind the percentage).
pub fn woven_count(conn: &Connection, reader: &Reader) -> Result<i64> {
    reader.scope().count(conn, "memory m", WOVEN_PREDICATE)
}

pub const COLD30_DEFINITION: &str = "cold30 is the percentage of VISIBLE rows older than 30 days with `visits = 0` (never read); cold30_population is the number of visible rows older than 30 days. `visits` is the store's only read signal, so cold means never read, not 'not read in the last 30 days'.";

const LOG_SHARE_SUPPRESSED: &str =
    "log_share: no visible body characters — the share has no denominator";
const WOVEN_SUPPRESSED: &str = "woven: no visible rows — the share has no denominator";
const DUP_PAIRS_SUPPRESSED: &str = "dup_pairs: not computed in this call — the pair count is the `memory_dupes` finder (class `duplicate` only, NEIGHBOURS = 3 cap), which returns the pairs and their distances; `dup_pairs_min_distance` is not computed here either. Call `memory_dupes` for that number, and do not read this null as 0.";
const EDGES_PER_ROW_SUPPRESSED: &str =
    "edges_per_row: no visible rows — the ratio has no denominator";

fn cold30_reason(oldest_age_days: Option<f64>) -> String {
    match oldest_age_days {
        Some(age) => format!(
            "cold30: no visible rows older than 30 days — the 30d+ population is empty; the oldest visible row is {age:.1}d old"
        ),
        None => "cold30: no visible rows — the 30d+ population is empty".to_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Health {
    pub scope: &'static str,
    pub scope_note: &'static str,

    pub rows: i64,
    pub body_chars: i64,
    pub log_chars: i64,
    pub log_share: Option<f64>,
    pub log_share_definition: &'static str,

    pub dup_pairs: Option<i64>,
    pub dup_pairs_min_distance: Option<f64>,
    pub dup_pairs_definition: &'static str,

    pub woven: Option<f64>,
    pub woven_inbound: Option<f64>,
    pub woven_outbound: Option<f64>,
    pub woven_definition: &'static str,

    pub cold30: Option<f64>,
    pub cold30_population: i64,
    pub cold30_definition: &'static str,

    pub tag_distinct: i64,
    pub tag_singletons: i64,
    pub rows_untagged: i64,

    pub edges: i64,
    pub edges_per_row: Option<f64>,
    pub dangling: i64,

    /// Rows physically present past their deadline: a sweep that is behind. A
    /// stale row is a work queue, not a fault, so `recheck_by` would not be here.
    pub expired_unswept: i64,

    pub suppressed: Vec<String>,
}

fn percent(part: i64, whole: i64) -> Option<f64> {
    if whole <= 0 {
        None
    } else {
        Some(part as f64 * 100.0 / whole as f64)
    }
}

pub fn compute_seen(conn: &Connection, reader: &Reader) -> Result<Health> {
    let s = stats::compute(conn, reader)?;
    let measures = measure(conn, reader, s.oldest.as_deref())?;
    let rates = rates(&measures, &s);
    let dup_pairs: Option<i64> = None;
    let dup_pairs_min_distance: Option<f64> = None;
    let suppressed = suppressions(&measures, &rates, dup_pairs);

    Ok(Health {
        scope: SCOPE,
        scope_note: SCOPE_NOTE,
        rows: s.memories,
        body_chars: s.body_chars,
        log_chars: measures.log_chars,
        log_share: rates.log_share,
        log_share_definition: LOG_SHARE_DEFINITION,
        dup_pairs,
        dup_pairs_min_distance,
        dup_pairs_definition: DUP_PAIRS_DEFINITION,
        woven: rates.woven,
        woven_inbound: rates.woven_inbound,
        woven_outbound: rates.woven_outbound,
        woven_definition: WOVEN_DEFINITION,
        cold30: rates.cold30,
        cold30_population: measures.cold30_population,
        cold30_definition: COLD30_DEFINITION,
        tag_distinct: s.distinct_tags,
        tag_singletons: s.singleton_tags,
        rows_untagged: s.untagged,
        edges: s.edges,
        edges_per_row: rates.edges_per_row,
        dangling: s.dangling,
        expired_unswept: s.expired_unswept,
        suppressed,
    })
}

struct Measures {
    log_chars: i64,
    woven: i64,
    woven_inbound: i64,
    woven_outbound: i64,
    cold30_population: i64,
    cold30_count: i64,
    oldest_age_days: Option<f64>,
}

fn measure(conn: &Connection, reader: &Reader, oldest: Option<&str>) -> Result<Measures> {
    let scope = reader.scope();
    let log_clause = LOG_CLASS_PREFIXES
        .iter()
        .map(|p| format!("key GLOB '{p}*'"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let log_chars = scope.sum(conn, "memory", "length(body)", &log_clause)?;

    let woven_inbound = scope.count(
        conn,
        "memory m",
        "m.key IN (SELECT l.to_key FROM memory_link l WHERE l.to_type = 'memory' \
                    AND l.from_id IN (SELECT id FROM memory WHERE {pred}))",
    )?;
    let woven_outbound = scope.count(
        conn,
        "memory m",
        "m.id IN (SELECT l.from_id FROM memory_link l WHERE l.to_type = 'memory' \
                    AND l.to_key IN (SELECT t.key FROM memory t WHERE {pred}))",
    )?;
    let woven = woven_count(conn, reader)?;

    let older_than_30d = "created < datetime('now', '-30 days')";
    let cold30_population = scope.count(conn, "memory", older_than_30d)?;
    let cold30_count = scope.count(conn, "memory", &format!("{older_than_30d} AND visits = 0"))?;
    let oldest_age_days = oldest
        .map(|created| {
            conn.query_row(
                "SELECT julianday('now') - julianday(?1)",
                rusqlite::params![created],
                |r| r.get(0),
            )
        })
        .transpose()?;

    Ok(Measures {
        log_chars,
        woven,
        woven_inbound,
        woven_outbound,
        cold30_population,
        cold30_count,
        oldest_age_days,
    })
}

struct Rates {
    log_share: Option<f64>,
    woven: Option<f64>,
    woven_inbound: Option<f64>,
    woven_outbound: Option<f64>,
    cold30: Option<f64>,
    edges_per_row: Option<f64>,
}

fn rates(measures: &Measures, s: &stats::Stats) -> Rates {
    Rates {
        log_share: percent(measures.log_chars, s.body_chars),
        woven: percent(measures.woven, s.memories),
        woven_inbound: percent(measures.woven_inbound, s.memories),
        woven_outbound: percent(measures.woven_outbound, s.memories),
        cold30: percent(measures.cold30_count, measures.cold30_population),
        edges_per_row: (s.memories > 0).then(|| s.edges as f64 / s.memories as f64),
    }
}

fn suppressions(measures: &Measures, rates: &Rates, dup_pairs: Option<i64>) -> Vec<String> {
    let mut suppressed = Vec::new();
    if rates.cold30.is_none() {
        suppressed.push(cold30_reason(measures.oldest_age_days));
    }
    if rates.log_share.is_none() {
        suppressed.push(LOG_SHARE_SUPPRESSED.to_string());
    }
    if rates.woven.is_none() {
        suppressed.push(WOVEN_SUPPRESSED.to_string());
    }
    if dup_pairs.is_none() {
        suppressed.push(DUP_PAIRS_SUPPRESSED.to_string());
    }
    if rates.edges_per_row.is_none() {
        suppressed.push(EDGES_PER_ROW_SUPPRESSED.to_string());
    }
    suppressed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_ratio_is_none_not_zero() {
        assert_eq!(percent(0, 0), None);
        assert_eq!(percent(1, 0), None);
        assert_eq!(percent(0, 4), Some(0.0));
        assert_eq!(percent(1, 4), Some(25.0));
    }

    #[test]
    fn the_dup_pairs_definition_names_the_neighbour_cap() {
        assert!(DUP_PAIRS_DEFINITION.contains("3 nearest neighbours"));
        assert!(DUP_PAIRS_DEFINITION.contains("not from an all-pairs search"));
    }
}
