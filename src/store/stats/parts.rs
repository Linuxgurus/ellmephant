use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::Connection;
use rusqlite::types::Value;

use crate::error::Result;
use crate::store::scope::Scope;
use crate::store::tags;

use super::{TOP_CONNECTED, TOP_TAGS, TOP_UNVOTED, TOP_USEFUL, UNVOTED_MIN_VISITS};

pub(super) fn query_row<T>(
    conn: &Connection,
    template: &str,
    extra: &[Value],
    map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<T> {
    Scope::all_live().query_row(conn, template, extra, map)
}

pub(super) fn rows<T>(
    conn: &Connection,
    template: &str,
    extra: &[Value],
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    Scope::all_live().query(conn, template, extra, map)
}

pub(super) fn count(conn: &Connection, table: &str, clause: &str) -> Result<i64> {
    Scope::all_live().count(conn, table, clause)
}

#[derive(Clone)]
pub(super) struct Totals {
    pub(super) memories: i64,
    pub(super) body_chars: i64,
    pub(super) body_min: i64,
    pub(super) body_max: i64,
    pub(super) title_chars: i64,
    pub(super) with_source: i64,
    pub(super) tagged: i64,
    pub(super) added_7d: i64,
    pub(super) added_30d: i64,
    pub(super) visits_total: i64,
    pub(super) useful_total: i64,
    pub(super) oldest: Option<String>,
    pub(super) newest: Option<String>,
}

pub(super) fn totals(conn: &Connection) -> Result<Totals> {
    query_row(
        conn,
        "SELECT count(*), \
                coalesce(sum(length(body)), 0), \
                coalesce(min(length(body)), 0), \
                coalesce(max(length(body)), 0), \
                coalesce(sum(length(title)), 0), \
                coalesce(sum(CASE WHEN source IS NOT NULL AND trim(source) <> '' THEN 1 ELSE 0 END), 0), \
                coalesce(sum(CASE WHEN tags <> '' THEN 1 ELSE 0 END), 0), \
                coalesce(sum(CASE WHEN created >= datetime('now', '-7 days') THEN 1 ELSE 0 END), 0), \
                coalesce(sum(CASE WHEN created >= datetime('now', '-30 days') THEN 1 ELSE 0 END), 0), \
                coalesce(sum(visits), 0), \
                coalesce(sum(times_useful), 0), \
                min(created), max(created) \
           FROM memory WHERE {pred}",
        &[],
        |r| {
            Ok(Totals {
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

pub(super) struct TagSummary {
    pub(super) top: Vec<(String, i64)>,
    pub(super) all: Vec<(String, i64)>,
    pub(super) distinct: i64,
    pub(super) assignments: i64,
    pub(super) singletons: i64,
}

pub(super) fn tag_summary(conn: &Connection, with_tags: bool) -> Result<TagSummary> {
    let rows = rows(conn, "SELECT tags FROM memory WHERE {pred}", &[], |r| {
        r.get::<_, String>(0)
    })?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for raw in rows {
        for tag in tags::decode(&raw) {
            *counts.entry(tag).or_default() += 1;
        }
    }
    let distinct = counts.len() as i64;
    let assignments = counts.values().sum();
    let singletons = counts.values().filter(|count| **count == 1).count() as i64;
    let mut sorted: Vec<(String, i64)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top: Vec<(String, i64)> = sorted.iter().take(TOP_TAGS).cloned().collect();
    let all = if with_tags { sorted } else { Vec::new() };
    Ok(TagSummary {
        top,
        all,
        distinct,
        assignments,
        singletons,
    })
}

pub(super) struct RowInfo {
    pub(super) id: i64,
    pub(super) key: String,
}

pub(super) fn row_index(conn: &Connection) -> Result<Vec<RowInfo>> {
    rows(conn, "SELECT id, key FROM memory WHERE {pred}", &[], |r| {
        Ok(RowInfo {
            id: r.get(0)?,
            key: r.get(1)?,
        })
    })
}

pub(super) struct LinkSummary {
    pub(super) edges: i64,
    pub(super) legacy_edges: i64,
    pub(super) judged_edges: i64,
    pub(super) orphans: i64,
    pub(super) components: i64,
    pub(super) largest: i64,
    pub(super) top: Vec<(String, i64)>,
    pub(super) total: i64,
    pub(super) tail: i64,
    pub(super) distribution: super::DegreeDistribution,
}

/// Every link row, kept only when BOTH ends are live rows. Returns the undirected pair ids.
fn live_edges(conn: &Connection, live: &HashSet<i64>) -> Result<Vec<(i64, i64, String)>> {
    let all = rows(
        conn,
        "SELECT a_id, b_id, why FROM memory_link ORDER BY a_id, b_id",
        &[],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    Ok(all
        .into_iter()
        .filter(|(a, b, _)| live.contains(a) && live.contains(b))
        .collect())
}

pub(super) fn link_summary(conn: &Connection, indexed: &[RowInfo]) -> Result<LinkSummary> {
    let live: HashSet<i64> = indexed.iter().map(|row| row.id).collect();
    let edges_rows = live_edges(conn, &live)?;
    let edges = edges_rows.len() as i64;
    let legacy_edges = edges_rows
        .iter()
        .filter(|(_, _, why)| why.starts_with(crate::store::links::LEGACY_WHY_PREFIX))
        .count() as i64;
    let judged_edges = edges - legacy_edges;
    let undirected: Vec<(i64, i64)> = edges_rows.iter().map(|(a, b, _)| (*a, *b)).collect();
    let (components, largest) = component_summaries(indexed, &undirected);
    let mut degree: HashMap<i64, i64> = HashMap::new();
    for (a, b) in &undirected {
        *degree.entry(*a).or_default() += 1;
        *degree.entry(*b).or_default() += 1;
    }
    let orphans = indexed
        .iter()
        .filter(|row| degree.get(&row.id).copied().unwrap_or(0) == 0)
        .count() as i64;
    let distribution = summarize_degree(indexed, &degree);
    Ok(LinkSummary {
        edges,
        legacy_edges,
        judged_edges,
        orphans,
        components,
        largest,
        top: distribution.top,
        total: distribution.total,
        tail: distribution.tail,
        distribution: distribution.distribution,
    })
}

pub(super) fn component_summaries(rows: &[RowInfo], edges: &[(i64, i64)]) -> (i64, i64) {
    let mut pos: HashMap<i64, usize> = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        pos.insert(row.id, i);
    }
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    for (a, b) in edges {
        let (Some(&ai), Some(&bi)) = (pos.get(a), pos.get(b)) else {
            continue;
        };
        union(&mut parent, ai, bi);
    }
    let mut sizes: HashMap<usize, i64> = HashMap::new();
    for i in 0..rows.len() {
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
    (components, largest)
}

pub(super) struct DegreeSummary {
    pub(super) top: Vec<(String, i64)>,
    pub(super) total: i64,
    pub(super) tail: i64,
    pub(super) distribution: super::DegreeDistribution,
}

pub(super) fn summarize_degree(rows: &[RowInfo], degree: &HashMap<i64, i64>) -> DegreeSummary {
    let mut distribution = super::DegreeDistribution::default();
    let mut ranked: Vec<(String, i64)> = Vec::new();
    for row in rows {
        let count = degree.get(&row.id).copied().unwrap_or(0);
        match count {
            0 => distribution.zero += 1,
            1 => distribution.one += 1,
            2..=5 => distribution.two_to_five += 1,
            _ => distribution.six_plus += 1,
        }
        if count > 0 {
            ranked.push((row.key.clone(), count));
        }
    }
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: i64 = ranked.iter().map(|(_, count)| count).sum();
    ranked.truncate(TOP_CONNECTED);
    let top_total: i64 = ranked.iter().map(|(_, count)| count).sum();
    DegreeSummary {
        top: ranked,
        total,
        tail: total - top_total,
        distribution,
    }
}

pub(super) struct Rankings {
    pub(super) useful: Vec<(String, i64)>,
    pub(super) unvoted_hot: Vec<(String, i64)>,
}

pub(super) fn useful_rankings(conn: &Connection) -> Result<Rankings> {
    let top_useful = rows(
        conn,
        "SELECT key, times_useful FROM memory WHERE times_useful > 0 AND ({pred}) \
          ORDER BY times_useful DESC, key LIMIT ?",
        &[(TOP_USEFUL as i64).into()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let unvoted_hot = rows(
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

pub(super) struct VersionSummary {
    pub(super) count: i64,
    pub(super) bytes: i64,
    pub(super) orphans: i64,
    pub(super) fts_rows: i64,
    pub(super) fts_bytes: i64,
}

pub(super) fn version_summary(conn: &Connection) -> Result<VersionSummary> {
    let (count, bytes) = query_row(
        conn,
        "SELECT coalesce(sum(CASE WHEN v.type = 'memory' AND m.id IS NOT NULL AND ({pred}) THEN 1 ELSE 0 END), 0), \
                coalesce(sum(CASE WHEN v.type = 'memory' AND m.id IS NOT NULL AND ({pred}) THEN length(v.content) ELSE 0 END), 0) \
           FROM memory_version v LEFT JOIN memory m ON m.key = v.key AND v.type = 'memory'",
        &[],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let orphans: i64 = conn.query_row(
        "SELECT count(*) FROM ( \
           SELECT DISTINCT v.key FROM memory_version v \
             LEFT JOIN memory m ON m.key = v.key AND v.type = 'memory' \
            WHERE v.type = 'memory' AND m.id IS NULL)",
        [],
        |r| r.get(0),
    )?;
    let (fts_rows, fts_bytes) = crate::store::version::fts_count(conn)?;
    Ok(VersionSummary {
        count,
        bytes,
        orphans,
        fts_rows,
        fts_bytes,
    })
}

pub(super) fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

pub(super) fn union(parent: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        parent[ra] = rb;
    }
}
