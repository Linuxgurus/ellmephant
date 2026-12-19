use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::{encode, links, tags, version};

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

/// What `linked` counts: the EDGE TABLE alone, either direction, whether or not the other end is
/// visible. `memory_health.woven` is the narrower count (both ends visible), so linked >= woven
/// and `linked_not_woven` is the difference (soma/ellmephant#372).
pub const LINKED_DEFINITION: &str = "linked is `rows - orphans`: VISIBLE rows with at least one `memory_link` edge in EITHER direction, counted from the EDGE TABLE ALONE — an edge counts even when its other end is not visible (missing, expired, or outside your audience). `memory_health.woven` counts the narrower set (an edge counts only when BOTH ends are visible), so linked >= woven always and `linked_not_woven` is the difference: rows whose only edges point at a non-visible or missing target.";
/// What `orphans` counts.
pub const ORPHANS_DEFINITION: &str = "orphans is the count of VISIBLE rows with NO `memory_link` edge in either direction, counted from the edge table alone (an edge to an invisible or missing target still counts as an edge here). `memory_search(orphans:true).total` uses the same predicate.";

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub memories: i64,
    pub db_bytes: u64,
    pub body_chars: i64,
    pub body_min: i64,
    pub body_max: i64,
    pub title_chars: i64,
    pub with_source: i64,
    pub commons: i64,
    pub unattributed: i64,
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
    /// VISIBLE rows `linked` counts but `memory_health.woven` does not: their only edges
    /// point at a target that is not a visible memory (soma/ellmephant#372).
    pub linked_not_woven: i64,
    pub linked_definition: &'static str,
    pub orphans_definition: &'static str,
    pub dangling: i64,
    pub link_components: i64,
    pub largest_component: i64,
    pub visits_total: i64,
    pub useful_total: i64,
    pub top_useful: Vec<(String, i64)>,
    /// Top visible rows by inbound memory `[[links]]` from visible referrers.
    pub top_cited: Vec<(String, i64)>,
    /// Total inbound memory edges targeting a visible row from a visible referrer.
    pub cited_total: i64,
    /// Inbound edges belonging to visible rows ranked below `top_cited`.
    pub cited_tail: i64,
    /// Visible-referrer memory edges whose target is not a visible live row.
    pub cited_unresolved: i64,
    /// Visible rows bucketed by inbound citation count (`zero` / `one` / `two_to_five` / `six_plus`).
    pub cited_distribution: CitedDistribution,
    pub unvoted_hot: Vec<(String, i64)>,
    pub oldest: Option<String>,
    pub newest: Option<String>,
    pub added_7d: i64,
    pub added_30d: i64,
    pub encode_pending: i64,
    pub encode_failed: i64,
    pub encode_oldest_s: Option<i64>,
    pub versions: i64,
    pub version_bytes: i64,
    pub version_orphans: i64,
    /// Live rows whose deadline is inside the next seven days.
    pub expiring_7d: i64,
    /// Rows physically present past their deadline — the sweep is behind.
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

pub fn vocabulary(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<(String, i64)>> {
    let mut counts = tags::list(conn, reader)?;
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(counts)
}

/// One aggregate scan of the rows the reader may see: every per-row total the digest reports.
struct Totals {
    memories: i64,
    body_chars: i64,
    body_min: i64,
    body_max: i64,
    title_chars: i64,
    with_source: i64,
    tagged: i64,
    added_7d: i64,
    added_30d: i64,
    visits_total: i64,
    useful_total: i64,
    oldest: Option<String>,
    newest: Option<String>,
}

impl Totals {
    fn read(conn: &Connection, scope: &crate::store::audience::Scope) -> Result<Self> {
        scope.row(
            conn,
            "SELECT count(*), coalesce(sum(length(body)), 0), coalesce(min(length(body)), 0), \
                    coalesce(max(length(body)), 0), coalesce(sum(length(title)), 0), \
                    coalesce(sum(CASE WHEN source IS NOT NULL AND trim(source) <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN tags <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN created >= datetime('now', '-7 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN created >= datetime('now', '-30 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(visits), 0), coalesce(sum(times_useful), 0), min(created), max(created) \
               FROM memory WHERE {pred}",
            |r| {
                Ok(Self {
                    memories: r.get(0)?,
                    body_chars: r.get(1)?,
                    body_min: r.get(2)?,
                    body_max: r.get(3)?,
                    title_chars: r.get(4)?,
                    with_source: r.get(5)?,
                    tagged: r.get(6)?,
                    added_7d: r.get(7)?,
                    added_30d: r.get(8)?,
                    visits_total: r.get(9)?,
                    useful_total: r.get(10)?,
                    oldest: r.get(11)?,
                    newest: r.get(12)?,
                })
            },
        )
    }
}

/// The store-wide split of unattributed rows; independent of any reader's audience.
fn attribution(conn: &Connection) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT sum(CASE WHEN lower(trim(asserted_by)) NOT IN ('', 'anonymous') THEN 1 ELSE 0 END), \
                sum(CASE WHEN lower(trim(asserted_by)) IN ('', 'anonymous') THEN 1 ELSE 0 END) \
           FROM memory WHERE owner IS NULL",
        [],
        |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
    )?)
}

pub fn compute(conn: &Connection, reader: &crate::store::audience::Reader) -> Result<Stats> {
    let scope = reader.scope();
    let t = Totals::read(conn, &scope)?;
    let (commons, unattributed) = attribution(conn)?;
    let tags = tag_summary(conn, reader)?;
    let visible_keys = reader.visible_keys(conn)?;
    let links = link_summary(conn, reader, &scope, visible_keys.as_ref())?;
    let woven = crate::store::health::woven_count(conn, reader)?;
    let citations = citation_summary(conn, &scope, visible_keys.as_ref())?;
    let rankings = useful_rankings(conn, &scope)?;
    let queue = encode::counts(conn)?;
    let versions = version_summary(conn, &scope, visible_keys.as_ref())?;
    let db_bytes = conn.path().map(|p| disk_bytes(Path::new(p))).unwrap_or(0);
    let expiring_7d = scope.count(
        conn,
        "memory",
        "keep_until IS NOT NULL AND keep_until > datetime('now') \
         AND keep_until <= datetime('now', '+7 days')",
    )?;
    let expired_unswept = crate::store::expire::expired_unswept(conn)?;

    Ok(Stats {
        memories: t.memories,
        db_bytes,
        body_chars: t.body_chars,
        body_min: t.body_min,
        body_max: t.body_max,
        title_chars: t.title_chars,
        with_source: t.with_source,
        tag_assignments: tags.assignments,
        distinct_tags: tags.distinct,
        tagged: t.tagged,
        untagged: t.memories - t.tagged,
        singleton_tags: tags.singletons,
        top_tags: tags.top,
        all_tags: Vec::new(),
        edges: links.edges,
        linked: t.memories - links.orphans,
        orphans: links.orphans,
        linked_not_woven: (t.memories - links.orphans) - woven,
        linked_definition: LINKED_DEFINITION,
        orphans_definition: ORPHANS_DEFINITION,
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
        versions: versions.count,
        version_bytes: versions.bytes,
        version_orphans: versions.orphans,
        expiring_7d,
        expired_unswept,
        commons,
        unattributed,
    })
}

struct TagSummary {
    top: Vec<(String, i64)>,
    distinct: i64,
    assignments: i64,
    singletons: i64,
}

fn tag_summary(conn: &Connection, reader: &crate::store::audience::Reader) -> Result<TagSummary> {
    let mut counts = tags::list(conn, reader)?;
    let distinct = counts.len() as i64;
    let assignments = counts.iter().map(|(_, count)| count).sum();
    let singletons = counts.iter().filter(|(_, count)| *count == 1).count() as i64;
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts.truncate(TOP_TAGS);
    Ok(TagSummary {
        top: counts,
        distinct,
        assignments,
        singletons,
    })
}

struct LinkSummary {
    edges: i64,
    orphans: i64,
    dangling: i64,
    components: i64,
    largest: i64,
}

fn link_summary(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
    scope: &crate::store::audience::Scope,
    visible_keys: Option<&std::collections::HashSet<String>>,
) -> Result<LinkSummary> {
    let edges = scope.count(
        conn,
        "memory_link l JOIN memory m ON m.id = l.from_id",
        "l.to_type = 'memory'",
    )?;
    let dangling = links::dangling(conn, reader)?
        .into_iter()
        .filter(|d| visible_keys.is_none_or(|keys| d.from_keys.iter().any(|k| keys.contains(k))))
        .count() as i64;
    let orphans = scope.count(conn, "memory m", "m.id NOT IN (SELECT from_id FROM memory_link) AND m.key NOT IN (SELECT to_key FROM memory_link WHERE to_type = 'memory')")?;
    let (components, largest) = match visible_keys {
        None => component_sizes(conn)?,
        Some(keys) => component_sizes_of(conn, keys)?,
    };
    Ok(LinkSummary {
        edges,
        orphans,
        dangling,
        components,
        largest,
    })
}

struct CitationSummary {
    top: Vec<(String, i64)>,
    total: i64,
    tail: i64,
    unresolved: i64,
    distribution: CitedDistribution,
}

/// Rank visible rows by inbound `[[links]]` from visible referrers. Edges count only when both
/// ends are visible and live, matching `memory_backlinks`; edges whose target is missing, expired
/// or outside the reader's audience are `unresolved`, so `total + unresolved == edges`.
fn citation_summary(
    conn: &Connection,
    scope: &crate::store::audience::Scope,
    visible_keys: Option<&std::collections::HashSet<String>>,
) -> Result<CitationSummary> {
    let raw: Vec<(String, i64)> = scope.query(
        conn,
        "SELECT l.to_key, count(*) FROM memory_link l JOIN memory m ON m.id = l.from_id \
          WHERE l.to_type = 'memory' AND ({pred}) GROUP BY l.to_key",
        &[],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let keys: Vec<String> = match visible_keys {
        Some(keys) => keys.iter().cloned().collect(),
        None => {
            let mut stmt = conn.prepare("SELECT key FROM memory")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    let visible: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
    let mut inbound: HashMap<String, i64> = HashMap::new();
    let mut unresolved = 0i64;
    for (key, count) in raw {
        if visible.contains(key.as_str()) {
            inbound.insert(key, count);
        } else {
            unresolved += count;
        }
    }
    let mut distribution = CitedDistribution::default();
    let mut ranked: Vec<(String, i64)> = Vec::new();
    for key in &keys {
        let count = inbound.get(key).copied().unwrap_or(0);
        match count {
            0 => distribution.zero += 1,
            1 => distribution.one += 1,
            2..=5 => distribution.two_to_five += 1,
            _ => distribution.six_plus += 1,
        }
        if count > 0 {
            ranked.push((key.clone(), count));
        }
    }
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: i64 = ranked.iter().map(|(_, count)| count).sum();
    ranked.truncate(TOP_CITED);
    let top_total: i64 = ranked.iter().map(|(_, count)| count).sum();
    Ok(CitationSummary {
        top: ranked,
        total,
        tail: total - top_total,
        unresolved,
        distribution,
    })
}

struct Rankings {
    useful: Vec<(String, i64)>,
    unvoted_hot: Vec<(String, i64)>,
}

fn useful_rankings(conn: &Connection, scope: &crate::store::audience::Scope) -> Result<Rankings> {
    let top_useful = scope.query(
        conn,
        "SELECT key, times_useful FROM memory WHERE times_useful > 0 AND ({pred}) \
          ORDER BY times_useful DESC, key LIMIT ?",
        &[(TOP_USEFUL as i64).into()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let unvoted_hot = scope.query(
        conn,
        "SELECT key, visits FROM memory WHERE times_useful = 0 AND visits >= ? AND ({pred}) \
          ORDER BY visits DESC, key LIMIT ?",
        &[UNVOTED_MIN_VISITS.into(), (TOP_UNVOTED as i64).into()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Rankings {
        useful: top_useful,
        unvoted_hot,
    })
}

struct VersionSummary {
    count: i64,
    bytes: i64,
    orphans: i64,
}

fn version_summary(
    conn: &Connection,
    scope: &crate::store::audience::Scope,
    visible_keys: Option<&std::collections::HashSet<String>>,
) -> Result<VersionSummary> {
    let (count, bytes) = if visible_keys.is_none() {
        version::count(conn)?
    } else {
        version::count_seen(conn, scope)?
    };
    let orphans: i64 = conn.query_row(
        "SELECT count(DISTINCT v.key) FROM memory_version v \
          LEFT JOIN memory m ON m.key = v.key \
          WHERE m.id IS NULL",
        [],
        |r| r.get(0),
    )?;
    Ok(VersionSummary {
        count,
        bytes,
        orphans,
    })
}

fn component_sizes(conn: &Connection) -> Result<(i64, i64)> {
    component_sizes_of(conn, &std::collections::HashSet::new())
}

fn component_sizes_of(
    conn: &Connection,
    only: &std::collections::HashSet<String>,
) -> Result<(i64, i64)> {
    let mut nodes: Vec<i64> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut stmt = conn.prepare("SELECT id, key FROM memory")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, key) = row?;
        if !only.is_empty() && !only.contains(&key) {
            continue;
        }
        by_key.insert(key, nodes.len());
        nodes.push(id);
    }
    let pos: HashMap<i64, usize> = nodes.iter().enumerate().map(|(i, id)| (*id, i)).collect();

    let mut parent: Vec<usize> = (0..nodes.len()).collect();
    let mut stmt =
        conn.prepare("SELECT from_id, to_key FROM memory_link WHERE to_type = 'memory'")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (from_id, to_key) = row?;
        if let (Some(&a), Some(&b)) = (pos.get(&from_id), by_key.get(&to_key)) {
            union(&mut parent, a, b);
        }
    }

    let mut sizes: HashMap<usize, i64> = HashMap::new();
    for i in 0..parent.len() {
        let root = find(&mut parent, i);
        *sizes.entry(root).or_default() += 1;
    }
    let mut components = 0;
    let mut largest = 0;
    for &size in sizes.values() {
        if size >= 2 {
            components += 1;
        }
        largest = largest.max(size);
    }
    Ok((components, largest))
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        parent[ra] = rb;
    }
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
            memories,
            db_bytes: 0,
            body_chars: 200,
            body_min: 10,
            body_max: 90,
            title_chars: 40,
            with_source: 1,
            tag_assignments,
            distinct_tags,
            tagged: 2,
            untagged: 0,
            singleton_tags: 0,
            top_tags: Vec::new(),
            all_tags: Vec::new(),
            edges: 0,
            linked: 0,
            orphans: 0,
            linked_not_woven: 0,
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
            versions: 0,
            version_bytes: 0,
            version_orphans: 0,
            expiring_7d: 0,
            expired_unswept: 0,
            commons: 0,
            unattributed: 0,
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
