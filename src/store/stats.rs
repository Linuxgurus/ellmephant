use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::audience::Reader;
use crate::store::{encode, project, tags};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatsScope {
    pub reader: String,
    pub sees_all: bool,
}

pub const LINKED_DEFINITION: &str = "linked is `rows - orphans`: VISIBLE rows the stats scope counts as having an edge. `orphans` is the complement: a visible row with no edge to a visible target and no inbound edge from a visible referrer. An edge whose target is MISSING from the store still counts as an edge (the row is linked and the target is counted in `dangling`); an edge to a hidden or expired target does NOT (the row is an orphan). `memory_health.woven` counts the narrower set (an edge counts only when BOTH ends are visible, and only the memory link kind), so linked >= woven and `linked_not_woven` (keys in `linked_not_woven_keys`) is the difference: rows linked only through a missing target or a project link.";
pub const ORPHANS_DEFINITION: &str = "orphans is the count of VISIBLE rows with no edge the reader can follow: no edge to a visible target and no inbound edge from a visible referrer. An edge to a missing key counts as an edge; an edge to a hidden or expired target does not. `orphans_total` is the ALL store count: rows with no `memory_link` edge row at all. `memory_search(orphans:true)` uses the store-wide predicate but its results are reader-scoped like every search.";

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub scope: StatsScope,
    pub memories: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memories_total: Option<i64>,
    pub db_bytes: u64,
    pub schema: i32,
    pub projects: i64,
    pub body_chars: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_chars_total: Option<i64>,
    pub body_min: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_min_total: Option<i64>,
    pub body_max: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_max_total: Option<i64>,
    pub title_chars: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_chars_total: Option<i64>,
    pub with_source: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with_source_total: Option<i64>,
    pub commons: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commons_total: Option<i64>,
    pub unattributed: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unattributed_total: Option<i64>,
    pub tag_assignments: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_assignments_total: Option<i64>,
    pub distinct_tags: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distinct_tags_total: Option<i64>,
    pub tagged: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tagged_total: Option<i64>,
    pub untagged: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untagged_total: Option<i64>,
    pub singleton_tags: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singleton_tags_total: Option<i64>,
    pub top_tags: Vec<(String, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_tags_total: Option<Vec<(String, i64)>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_tags: Vec<(String, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_tags_total: Option<Vec<(String, i64)>>,
    pub edges: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edges_total: Option<i64>,
    pub linked: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_total: Option<i64>,
    pub orphans: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orphans_total: Option<i64>,
    pub linked_not_woven: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_not_woven_total: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_not_woven_keys: Vec<String>,
    pub linked_definition: &'static str,
    pub orphans_definition: &'static str,
    pub dangling: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dangling_total: Option<i64>,
    pub link_components: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_components_total: Option<i64>,
    pub largest_component: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub largest_component_total: Option<i64>,
    pub visits_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visits_total_total: Option<i64>,
    pub useful_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub useful_total_total: Option<i64>,
    pub top_useful: Vec<(String, i64)>,
    pub top_cited: Vec<(String, i64)>,
    pub cited_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cited_total_total: Option<i64>,
    pub cited_tail: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cited_tail_total: Option<i64>,
    pub cited_unresolved: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cited_unresolved_total: Option<i64>,
    pub cited_distribution: CitedDistribution,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cited_distribution_total: Option<CitedDistribution>,
    pub unvoted_hot: Vec<(String, i64)>,
    pub oldest: Option<String>,
    pub newest: Option<String>,
    pub added_7d: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_7d_total: Option<i64>,
    pub added_30d: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_30d_total: Option<i64>,
    pub encode_pending: i64,
    pub encode_failed: i64,
    pub encode_oldest_s: Option<i64>,
    pub short_term_pending: i64,
    pub short_term_oldest_unencoded_age_s: Option<i64>,
    pub versions: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions_total: Option<i64>,
    pub version_bytes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_bytes_total: Option<i64>,
    pub version_orphans: i64,
    pub version_fts_rows: i64,
    pub version_fts_bytes: i64,
    pub expiring_7d: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiring_7d_total: Option<i64>,
    pub expired_unswept: i64,
    pub recheck_due: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recheck_due_total: Option<i64>,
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

fn diff(visible: i64, total: i64) -> Option<i64> {
    (visible != total).then_some(total)
}

pub fn linked_not_woven_keys(conn: &Connection, reader: &Reader) -> Result<Vec<String>> {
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
    reader.scope().rows(conn, &clause, |r| r.get(0))
}

pub fn vocabulary(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<(String, i64)>> {
    let mut counts = tags::list(conn, reader)?;
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(counts)
}

pub fn compute(conn: &Connection, reader: &Reader) -> Result<Stats> {
    compute_with(conn, reader, false)
}

pub fn compute_with(conn: &Connection, reader: &Reader, with_tags: bool) -> Result<Stats> {
    let sides = Sides::new(reader);
    let (t, total) = Totals::read_pair(conn, &sides)?;
    let attr = attribution(conn, &sides)?;
    let tag_info = tag_summary(conn, &sides, with_tags)?;
    let rows = row_index(conn, &sides)?;
    let links = link_summary(conn, &sides, &rows)?;
    let woven = crate::store::health::woven_count(conn, reader)?;
    let woven_total = crate::store::audience::Scope::all_live().count(
        conn,
        "memory m",
        crate::store::health::WOVEN_PREDICATE,
    )?;
    let linked_not_woven = (t.memories - links.orphans) - woven;
    let gap_keys = linked_not_woven_keys(conn, reader)?;
    let citations = citation_summary(conn, &sides, &rows)?;
    let rankings = useful_rankings(conn, &sides)?;
    let queue = encode::counts(conn)?;
    let short_queue = crate::store::short_term_vec::counts(conn)?;
    let versions = version_summary(conn, &sides)?;
    let db_bytes = conn.path().map(|p| disk_bytes(Path::new(p))).unwrap_or(0);
    let (expiring_7d, expiring_7d_total) = sides.count_pair(
        conn,
        "memory",
        "keep_until IS NOT NULL AND keep_until > datetime('now') \
         AND keep_until <= datetime('now', '+7 days')",
    )?;
    let expired_unswept = crate::store::expire::expired_unswept(conn)?;
    let (recheck_due, recheck_due_total) = sides.count_pair(
        conn,
        "memory",
        "recheck_by IS NOT NULL AND trim(recheck_by) <> '' AND recheck_by <= datetime('now')",
    )?;
    let reader_label = match reader.pen_name() {
        Some(name) => name.to_string(),
        None if reader.is_maintenance() => "maintenance".to_string(),
        None => crate::identity::ANONYMOUS.to_string(),
    };

    Ok(Stats {
        scope: StatsScope {
            reader: reader_label,
            sees_all: reader.is_maintenance(),
        },
        memories: t.memories,
        memories_total: diff(t.memories, total.memories),
        db_bytes,
        schema: crate::db::migrate::latest(),
        projects: project::count(conn)?,
        body_chars: t.body_chars,
        body_chars_total: diff(t.body_chars, total.body_chars),
        body_min: t.body_min,
        body_min_total: diff(t.body_min, total.body_min),
        body_max: t.body_max,
        body_max_total: diff(t.body_max, total.body_max),
        title_chars: t.title_chars,
        title_chars_total: diff(t.title_chars, total.title_chars),
        with_source: t.with_source,
        with_source_total: diff(t.with_source, total.with_source),
        commons: attr.commons,
        commons_total: diff(attr.commons, attr.commons_total),
        unattributed: attr.unattributed,
        unattributed_total: diff(attr.unattributed, attr.unattributed_total),
        tag_assignments: tag_info.assignments,
        tag_assignments_total: diff(tag_info.assignments, tag_info.assignments_total),
        distinct_tags: tag_info.distinct,
        distinct_tags_total: diff(tag_info.distinct, tag_info.distinct_total),
        tagged: t.tagged,
        tagged_total: diff(t.tagged, total.tagged),
        untagged: t.memories - t.tagged,
        untagged_total: diff(t.memories - t.tagged, total.memories - total.tagged),
        singleton_tags: tag_info.singletons,
        singleton_tags_total: diff(tag_info.singletons, tag_info.singletons_total),
        top_tags: tag_info.top,
        top_tags_total: tag_info.top_total,
        all_tags: tag_info.all,
        all_tags_total: tag_info.all_total,
        edges: links.edges,
        edges_total: diff(links.edges, links.edges_total),
        linked: t.memories - links.orphans,
        linked_total: diff(
            t.memories - links.orphans,
            total.memories - links.orphans_total,
        ),
        linked_not_woven,
        linked_not_woven_total: diff(
            linked_not_woven,
            (total.memories - links.orphans_total) - woven_total,
        ),
        linked_not_woven_keys: gap_keys,
        linked_definition: LINKED_DEFINITION,
        orphans_definition: ORPHANS_DEFINITION,
        orphans: links.orphans,
        orphans_total: diff(links.orphans, links.orphans_total),
        dangling: links.dangling,
        dangling_total: diff(links.dangling, links.dangling_total),
        link_components: links.components,
        link_components_total: diff(links.components, links.components_total),
        largest_component: links.largest,
        largest_component_total: diff(links.largest, links.largest_total),
        visits_total: t.visits_total,
        visits_total_total: diff(t.visits_total, total.visits_total),
        useful_total: t.useful_total,
        useful_total_total: diff(t.useful_total, total.useful_total),
        top_useful: rankings.useful,
        top_cited: citations.visible.top,
        cited_total: citations.visible.total,
        cited_total_total: diff(citations.visible.total, citations.total.total),
        cited_tail: citations.visible.tail,
        cited_tail_total: diff(citations.visible.tail, citations.total.tail),
        cited_unresolved: citations.visible.unresolved,
        cited_unresolved_total: diff(citations.visible.unresolved, citations.total.unresolved),
        cited_distribution_total: (citations.visible.distribution != citations.total.distribution)
            .then_some(citations.total.distribution.clone()),
        cited_distribution: citations.visible.distribution,
        unvoted_hot: rankings.unvoted_hot,
        oldest: t.oldest,
        newest: t.newest,
        added_7d: t.added_7d,
        added_7d_total: diff(t.added_7d, total.added_7d),
        added_30d: t.added_30d,
        added_30d_total: diff(t.added_30d, total.added_30d),
        encode_pending: queue.pending,
        encode_failed: queue.failed,
        encode_oldest_s: queue.oldest_s,
        short_term_pending: short_queue.pending,
        short_term_oldest_unencoded_age_s: short_queue.oldest_s,
        versions: versions.count,
        versions_total: diff(versions.count, versions.count_total),
        version_bytes: versions.bytes,
        version_bytes_total: diff(versions.bytes, versions.bytes_total),
        version_orphans: versions.orphans,
        version_fts_rows: versions.fts_rows,
        version_fts_bytes: versions.fts_bytes,
        expiring_7d,
        expiring_7d_total: diff(expiring_7d, expiring_7d_total),
        expired_unswept,
        recheck_due,
        recheck_due_total: diff(recheck_due, recheck_due_total),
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

    fn sample(memories: i64, tag_assignments: i64, distinct_tags: i64) -> Stats {
        Stats {
            scope: StatsScope {
                reader: "anonymous".into(),
                sees_all: false,
            },
            memories,
            memories_total: None,
            db_bytes: 0,
            schema: 0,
            projects: 0,
            body_chars: 200,
            body_chars_total: None,
            body_min: 10,
            body_min_total: None,
            body_max: 90,
            body_max_total: None,
            title_chars: 40,
            title_chars_total: None,
            with_source: 1,
            with_source_total: None,
            tag_assignments,
            tag_assignments_total: None,
            distinct_tags,
            distinct_tags_total: None,
            tagged: 2,
            tagged_total: None,
            untagged: 0,
            untagged_total: None,
            singleton_tags: 0,
            singleton_tags_total: None,
            top_tags: Vec::new(),
            top_tags_total: None,
            all_tags: Vec::new(),
            all_tags_total: None,
            edges: 0,
            edges_total: None,
            linked: 0,
            linked_total: None,
            linked_not_woven: 0,
            linked_not_woven_total: None,
            linked_not_woven_keys: Vec::new(),
            linked_definition: LINKED_DEFINITION,
            orphans_definition: ORPHANS_DEFINITION,
            orphans: 0,
            orphans_total: None,
            dangling: 0,
            dangling_total: None,
            link_components: 0,
            link_components_total: None,
            largest_component: 0,
            largest_component_total: None,
            visits_total: 0,
            visits_total_total: None,
            useful_total: 0,
            useful_total_total: None,
            top_useful: Vec::new(),
            top_cited: Vec::new(),
            cited_total: 0,
            cited_total_total: None,
            cited_tail: 0,
            cited_tail_total: None,
            cited_unresolved: 0,
            cited_unresolved_total: None,
            cited_distribution: CitedDistribution::default(),
            cited_distribution_total: None,
            unvoted_hot: Vec::new(),
            oldest: None,
            newest: None,
            added_7d: 0,
            added_7d_total: None,
            added_30d: 0,
            added_30d_total: None,
            encode_pending: 0,
            encode_failed: 0,
            encode_oldest_s: None,
            short_term_pending: 0,
            short_term_oldest_unencoded_age_s: None,
            versions: 0,
            versions_total: None,
            version_bytes: 0,
            version_bytes_total: None,
            version_orphans: 0,
            version_fts_rows: 0,
            version_fts_bytes: 0,
            expiring_7d: 0,
            expiring_7d_total: None,
            expired_unswept: 0,
            recheck_due: 0,
            recheck_due_total: None,
            commons: 0,
            commons_total: None,
            unattributed: 0,
            unattributed_total: None,
        }
    }

    #[test]
    fn averages_divide_and_guard_the_empty_store() {
        let s = sample(4, 8, 2);
        assert!((s.avg_body_chars() - 50.0).abs() < 1e-9);
        assert!((s.avg_tags_per_memory() - 2.0).abs() < 1e-9);
        assert!((s.avg_memories_per_tag() - 4.0).abs() < 1e-9);
        assert!((s.tagged_ratio() - 0.5).abs() < 1e-9);

        let empty = sample(0, 0, 0);
        assert_eq!(empty.avg_body_chars(), 0.0);
        assert_eq!(empty.avg_tags_per_memory(), 0.0);
        assert_eq!(empty.avg_memories_per_tag(), 0.0);
        assert_eq!(empty.source_ratio(), 0.0);
    }
}
