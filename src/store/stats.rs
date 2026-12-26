use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::scope::Scope;
use crate::store::{encode, tags};

mod parts;
use parts::*;

pub const TOP_TAGS: usize = 10;

pub const TOP_USEFUL: usize = 5;

pub const TOP_CITED: usize = 10;

pub const TOP_UNVOTED: usize = 5;

pub const UNVOTED_MIN_VISITS: i64 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CitedDistribution {
    pub zero: i64,
    pub one: i64,
    pub two_to_five: i64,
    pub six_plus: i64,
}

pub const LINKED_DEFINITION: &str = "linked is `rows - orphans`: rows the stats count as having an edge. `orphans` is the complement: a row with no edge to a live target and no inbound edge from a live referrer. An edge whose target is MISSING from the store still counts as an edge (the row is linked and the target is counted in `dangling`); an edge to an expired target does NOT. `memory_health.woven` counts the narrower set (an edge counts only when BOTH ends are live, and only the memory link kind), so linked >= woven and `linked_not_woven` (keys in `linked_not_woven_keys`) is the difference: rows linked only through a missing target.";
pub const ORPHANS_DEFINITION: &str = "orphans is the count of rows with no edge a reader can follow: no edge to a live target and no inbound edge from a live referrer. An edge to a missing key counts as an edge; an edge to an expired target does not. `orphans_total` is the ALL store count: rows with no `memory_link` edge row at all. `memory_search(orphans:true)` uses the store-wide predicate.";

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub memories: i64,
    pub db_bytes: u64,
    pub schema: i32,
    pub body_chars: i64,
    pub body_min: i64,
    pub body_max: i64,
    pub title_chars: i64,
    pub with_source: i64,
    pub tag_assignments: i64,
    pub distinct_tags: i64,
    pub tagged: i64,
    pub untagged: i64,
    pub singleton_tags: i64,
    pub top_tags: Vec<(String, i64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_tags: Vec<(String, i64)>,
    pub edges: i64,
    pub linked: i64,
    pub orphans: i64,
    pub linked_not_woven: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_not_woven_keys: Vec<String>,
    pub linked_definition: &'static str,
    pub orphans_definition: &'static str,
    pub dangling: i64,
    pub link_components: i64,
    pub largest_component: i64,
    pub visits_total: i64,
    pub useful_total: i64,
    pub top_useful: Vec<(String, i64)>,
    pub top_cited: Vec<(String, i64)>,
    pub cited_total: i64,
    pub cited_tail: i64,
    pub cited_unresolved: i64,
    pub cited_distribution: CitedDistribution,
    pub unvoted_hot: Vec<(String, i64)>,
    pub oldest: Option<String>,
    pub newest: Option<String>,
    pub added_7d: i64,
    pub added_30d: i64,
    pub encode_pending: i64,
    pub encode_failed: i64,
    pub encode_oldest_s: Option<i64>,
    pub short_term_pending: i64,
    pub short_term_oldest_unencoded_age_s: Option<i64>,
    pub versions: i64,
    pub version_bytes: i64,
    pub version_orphans: i64,
    pub version_fts_rows: i64,
    pub version_fts_bytes: i64,
    pub expiring_7d: i64,
    pub expired_unswept: i64,
}

impl Stats {
    pub fn avg_body_chars(&self) -> f64 {
        ratio(self.body_chars, self.memories)
    }

    pub fn avg_tags_per_memory(&self) -> f64 {
        ratio(self.tag_assignments, self.memories)
    }

    pub fn avg_memories_per_tag(&self) -> f64 {
        ratio(self.tag_assignments, self.distinct_tags)
    }

    pub fn source_ratio(&self) -> f64 {
        ratio(self.with_source, self.memories)
    }

    pub fn tagged_ratio(&self) -> f64 {
        ratio(self.tagged, self.memories)
    }
}

fn ratio(a: i64, b: i64) -> f64 {
    if b <= 0 { 0.0 } else { a as f64 / b as f64 }
}

pub fn linked_not_woven_keys(conn: &Connection) -> Result<Vec<String>> {
    let orphaning = "NOT EXISTS (SELECT 1 FROM memory_link l WHERE l.from_id = m.id AND ( \
             l.to_type <> 'memory' \
             OR l.to_key NOT IN (SELECT key FROM memory) \
             OR l.to_key IN (SELECT key FROM memory WHERE {pred}))) \
         AND NOT EXISTS (SELECT 1 FROM memory_link l JOIN memory r ON r.id = l.from_id \
             WHERE l.to_type = 'memory' AND l.to_key = m.key AND ({pred}))";
    let clause = format!(
        "SELECT m.key FROM memory m WHERE ({{pred}}) AND NOT ({orphaning}) AND NOT ({}) ORDER BY m.key",
        crate::store::health::WOVEN_PREDICATE
    );
    Scope::all_live().rows(conn, &clause, |r| r.get(0))
}

pub fn vocabulary(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut counts = tags::list(conn)?;
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(counts)
}

pub fn compute(conn: &Connection) -> Result<Stats> {
    compute_with(conn, false)
}

pub fn compute_with(conn: &Connection, with_tags: bool) -> Result<Stats> {
    let t = totals(conn)?;
    let tag_info = tag_summary(conn, with_tags)?;
    let rows = row_index(conn)?;
    let links = link_summary(conn, &rows)?;
    let woven = crate::store::health::woven_count(conn)?;
    let linked_not_woven = (t.memories - links.orphans) - woven;
    let gap_keys = linked_not_woven_keys(conn)?;
    let citations = citation_summary(conn, &rows)?;
    let rankings = useful_rankings(conn)?;
    let queue = encode::counts(conn)?;
    let short_queue = crate::store::short_term_vec::counts(conn)?;
    let versions = version_summary(conn)?;
    let db_bytes = conn.path().map(|p| disk_bytes(Path::new(p))).unwrap_or(0);
    let expiring_7d = count(
        conn,
        "memory",
        "keep_until IS NOT NULL AND keep_until > datetime('now') \
         AND keep_until <= datetime('now', '+7 days')",
    )?;
    let expired_unswept = crate::store::expire::expired_unswept(conn)?;

    Ok(Stats {
        memories: t.memories,
        db_bytes,
        schema: crate::db::migrate::latest(),
        body_chars: t.body_chars,
        body_min: t.body_min,
        body_max: t.body_max,
        title_chars: t.title_chars,
        with_source: t.with_source,
        tag_assignments: tag_info.assignments,
        distinct_tags: tag_info.distinct,
        tagged: t.tagged,
        untagged: t.memories - t.tagged,
        singleton_tags: tag_info.singletons,
        top_tags: tag_info.top,
        all_tags: tag_info.all,
        edges: links.edges,
        linked: t.memories - links.orphans,
        linked_not_woven,
        linked_not_woven_keys: gap_keys,
        linked_definition: LINKED_DEFINITION,
        orphans_definition: ORPHANS_DEFINITION,
        orphans: links.orphans,
        dangling: links.dangling,
        link_components: links.components,
        largest_component: links.largest,
        visits_total: t.visits_total,
        useful_total: t.useful_total,
        top_useful: rankings.useful,
        top_cited: citations.top,
        cited_total: citations.total,
        cited_tail: citations.tail,
        cited_unresolved: citations.unresolved,
        cited_distribution: citations.distribution,
        unvoted_hot: rankings.unvoted_hot,
        oldest: t.oldest,
        newest: t.newest,
        added_7d: t.added_7d,
        added_30d: t.added_30d,
        encode_pending: queue.pending,
        encode_failed: queue.failed,
        encode_oldest_s: queue.oldest_s,
        short_term_pending: short_queue.pending,
        short_term_oldest_unencoded_age_s: short_queue.oldest_s,
        versions: versions.count,
        version_bytes: versions.bytes,
        version_orphans: versions.orphans,
        version_fts_rows: versions.fts_rows,
        version_fts_bytes: versions.fts_bytes,
        expiring_7d,
        expired_unswept,
    })
}

pub fn disk_bytes(db: &Path) -> u64 {
    let mut total = std::fs::metadata(db).map(|m| m.len()).unwrap_or(0);
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = db.as_os_str().to_os_string();
        sidecar.push(suffix);
        total += std::fs::metadata(&sidecar).map(|m| m.len()).unwrap_or(0);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_divide_and_guard_the_empty_store() {
        let mut s = Stats {
            memories: 4,
            db_bytes: 0,
            schema: 0,
            body_chars: 200,
            body_min: 10,
            body_max: 90,
            title_chars: 40,
            with_source: 1,
            tag_assignments: 8,
            distinct_tags: 2,
            tagged: 2,
            untagged: 2,
            singleton_tags: 0,
            top_tags: Vec::new(),
            all_tags: Vec::new(),
            edges: 0,
            linked: 0,
            orphans: 0,
            linked_not_woven: 0,
            linked_not_woven_keys: Vec::new(),
            linked_definition: LINKED_DEFINITION,
            orphans_definition: ORPHANS_DEFINITION,
            dangling: 0,
            link_components: 0,
            largest_component: 0,
            visits_total: 0,
            useful_total: 0,
            top_useful: Vec::new(),
            top_cited: Vec::new(),
            cited_total: 0,
            cited_tail: 0,
            cited_unresolved: 0,
            cited_distribution: CitedDistribution::default(),
            unvoted_hot: Vec::new(),
            oldest: None,
            newest: None,
            added_7d: 0,
            added_30d: 0,
            encode_pending: 0,
            encode_failed: 0,
            encode_oldest_s: None,
            short_term_pending: 0,
            short_term_oldest_unencoded_age_s: None,
            versions: 0,
            version_bytes: 0,
            version_orphans: 0,
            version_fts_rows: 0,
            version_fts_bytes: 0,
            expiring_7d: 0,
            expired_unswept: 0,
        };
        assert!((s.avg_body_chars() - 50.0).abs() < 1e-9);
        assert!((s.avg_tags_per_memory() - 2.0).abs() < 1e-9);
        assert!((s.avg_memories_per_tag() - 4.0).abs() < 1e-9);
        assert!((s.tagged_ratio() - 0.5).abs() < 1e-9);
        s.memories = 0;
        s.tag_assignments = 0;
        s.distinct_tags = 0;
        s.body_chars = 0;
        assert_eq!(s.avg_body_chars(), 0.0);
        assert_eq!(s.avg_tags_per_memory(), 0.0);
        assert_eq!(s.avg_memories_per_tag(), 0.0);
        assert_eq!(s.source_ratio(), 0.0);
    }
}
