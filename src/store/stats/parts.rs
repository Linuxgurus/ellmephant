use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::Connection;
use rusqlite::types::Value;

use crate::error::Result;
use crate::store::audience::{Reader, Scope};
use crate::store::tags;

use super::{CitedDistribution, TOP_CITED, TOP_TAGS, TOP_UNVOTED, TOP_USEFUL, UNVOTED_MIN_VISITS};
pub(super) struct Sides {
    pub(super) vis: Scope,
    pub(super) all: Scope,
}

impl Sides {
    pub(super) fn new(reader: &Reader) -> Self {
        Self {
            vis: reader.scope(),
            all: Scope::all_live(),
        }
    }

    fn render(&self, template: &str, extra: &[Value]) -> (String, Vec<Value>) {
        let (vis_sql, vis_binds) = self.vis.parts();
        let (all_sql, all_binds) = self.all.parts();
        let mut sql = String::with_capacity(template.len() + vis_sql.len() * 2);
        let mut binds: Vec<Value> = Vec::new();
        let mut extra = extra.iter();
        let mut rest = template;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("{vis}") {
                sql.push_str(vis_sql);
                binds.extend(vis_binds.iter().cloned().map(Value::from));
                rest = after;
            } else if let Some(after) = rest.strip_prefix("{all}") {
                sql.push_str(all_sql);
                binds.extend(all_binds.iter().cloned().map(Value::from));
                rest = after;
            } else {
                let ch = rest.chars().next().expect("non-empty");
                if ch == '?' {
                    binds.push(extra.next().expect("a bind for every `?`").clone());
                }
                sql.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
        debug_assert!(extra.next().is_none(), "a `?` for every bind");
        (sql, binds)
    }

    pub(super) fn query_row<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let (sql, binds) = self.render(template, extra);
        Ok(conn.query_row(&sql, rusqlite::params_from_iter(binds), map)?)
    }

    pub(super) fn rows<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let (sql, binds) = self.render(template, extra);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), map)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(super) fn count_pair(
        &self,
        conn: &Connection,
        table: &str,
        clause: &str,
    ) -> Result<(i64, i64)> {
        let filter = if clause.trim().is_empty() {
            "{all}".to_string()
        } else {
            format!("({clause}) AND {{all}}")
        };
        self.query_row(
            conn,
            &format!(
                "SELECT coalesce(sum(CASE WHEN {{vis}} THEN 1 ELSE 0 END), 0), count(*) \
                   FROM {table} WHERE {filter}"
            ),
            &[],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }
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

impl Totals {
    pub(super) fn read_pair(conn: &Connection, sides: &Sides) -> Result<(Totals, Totals)> {
        sides.query_row(
            conn,
            "SELECT count(*), \
                    coalesce(sum(CASE WHEN {vis} THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(length(body)), 0), \
                    coalesce(sum(CASE WHEN {vis} THEN length(body) ELSE 0 END), 0), \
                    coalesce(min(length(body)), 0), \
                    coalesce(min(CASE WHEN {vis} THEN length(body) END), 0), \
                    coalesce(max(length(body)), 0), \
                    coalesce(max(CASE WHEN {vis} THEN length(body) END), 0), \
                    coalesce(sum(length(title)), 0), \
                    coalesce(sum(CASE WHEN {vis} THEN length(title) ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN source IS NOT NULL AND trim(source) <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN {vis} AND source IS NOT NULL AND trim(source) <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN tags <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN {vis} AND tags <> '' THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN created >= datetime('now', '-7 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN {vis} AND created >= datetime('now', '-7 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN created >= datetime('now', '-30 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(CASE WHEN {vis} AND created >= datetime('now', '-30 days') THEN 1 ELSE 0 END), 0), \
                    coalesce(sum(visits), 0), \
                    coalesce(sum(CASE WHEN {vis} THEN visits ELSE 0 END), 0), \
                    coalesce(sum(times_useful), 0), \
                    coalesce(sum(CASE WHEN {vis} THEN times_useful ELSE 0 END), 0), \
                    min(CASE WHEN {vis} THEN created END), \
                    max(CASE WHEN {vis} THEN created END) \
               FROM memory WHERE {all}",
            &[],
            |r| {
                let total = Totals {
                    memories: r.get(0)?,
                    body_chars: r.get(2)?,
                    body_min: r.get(4)?,
                    body_max: r.get(6)?,
                    title_chars: r.get(8)?,
                    with_source: r.get(10)?,
                    tagged: r.get(12)?,
                    added_7d: r.get(14)?,
                    added_30d: r.get(16)?,
                    visits_total: r.get(18)?,
                    useful_total: r.get(20)?,
                    oldest: None,
                    newest: None,
                };
                let visible = Totals {
                    memories: r.get(1)?,
                    body_chars: r.get(3)?,
                    body_min: r.get(5)?,
                    body_max: r.get(7)?,
                    title_chars: r.get(9)?,
                    with_source: r.get(11)?,
                    tagged: r.get(13)?,
                    added_7d: r.get(15)?,
                    added_30d: r.get(17)?,
                    visits_total: r.get(19)?,
                    useful_total: r.get(21)?,
                    oldest: r.get(22)?,
                    newest: r.get(23)?,
                };
                Ok((visible, total))
            },
        )
    }
}

pub(super) struct Attribution {
    pub(super) commons: i64,
    pub(super) commons_total: i64,
    pub(super) unattributed: i64,
    pub(super) unattributed_total: i64,
}

pub(super) fn attribution(conn: &Connection, sides: &Sides) -> Result<Attribution> {
    sides.query_row(
        conn,
        "SELECT \
            coalesce(sum(CASE WHEN owner = (SELECT id FROM pen WHERE lower(name) = 'commons') THEN 1 ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN {vis} AND owner = (SELECT id FROM pen WHERE lower(name) = 'commons') THEN 1 ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN owner IS NULL THEN 1 ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN {vis} AND owner IS NULL THEN 1 ELSE 0 END), 0) \
           FROM memory WHERE {all}",
        &[],
        |r| {
            Ok(Attribution {
                commons_total: r.get(0)?,
                commons: r.get(1)?,
                unattributed_total: r.get(2)?,
                unattributed: r.get(3)?,
            })
        },
    )
}

pub(super) struct TagSummary {
    pub(super) top: Vec<(String, i64)>,
    pub(super) top_total: Option<Vec<(String, i64)>>,
    pub(super) all: Vec<(String, i64)>,
    pub(super) all_total: Option<Vec<(String, i64)>>,
    pub(super) distinct: i64,
    pub(super) distinct_total: i64,
    pub(super) assignments: i64,
    pub(super) assignments_total: i64,
    pub(super) singletons: i64,
    pub(super) singletons_total: i64,
}

pub(super) fn tag_summary(conn: &Connection, sides: &Sides, with_tags: bool) -> Result<TagSummary> {
    let rows = sides.rows(
        conn,
        "SELECT tags, CASE WHEN {vis} THEN 1 ELSE 0 END FROM memory WHERE {all}",
        &[],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )?;
    let mut visible: BTreeMap<String, i64> = BTreeMap::new();
    let mut total: BTreeMap<String, i64> = BTreeMap::new();
    for (raw, is_visible) in rows {
        for tag in tags::decode(&raw) {
            *total.entry(tag.clone()).or_default() += 1;
            if is_visible != 0 {
                *visible.entry(tag).or_default() += 1;
            }
        }
    }
    let distinct = visible.len() as i64;
    let distinct_total = total.len() as i64;
    let assignments = visible.values().sum();
    let assignments_total = total.values().sum();
    let singletons = visible.values().filter(|count| **count == 1).count() as i64;
    let singletons_total = total.values().filter(|count| **count == 1).count() as i64;
    let mut sorted: Vec<(String, i64)> = visible.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let pair_with_total = |items: &[(String, i64)]| -> Vec<(String, i64)> {
        items
            .iter()
            .map(|(tag, count)| (tag.clone(), total.get(tag).copied().unwrap_or(*count)))
            .collect()
    };
    let top: Vec<(String, i64)> = sorted.iter().take(TOP_TAGS).cloned().collect();
    let top_with_total = pair_with_total(&top);
    let top_total = (top_with_total != top).then_some(top_with_total);
    let all = if with_tags { sorted } else { Vec::new() };
    let all_with_total = pair_with_total(&all);
    let all_total = (with_tags && all_with_total != all).then_some(all_with_total);
    Ok(TagSummary {
        top,
        top_total,
        all,
        all_total,
        distinct,
        distinct_total,
        assignments,
        assignments_total,
        singletons,
        singletons_total,
    })
}

pub(super) struct RowInfo {
    pub(super) id: i64,
    pub(super) key: String,
    pub(super) visible: bool,
}

pub(super) fn row_index(conn: &Connection, sides: &Sides) -> Result<Vec<RowInfo>> {
    sides.rows(
        conn,
        "SELECT id, key, CASE WHEN {vis} THEN 1 ELSE 0 END FROM memory WHERE {all}",
        &[],
        |r| {
            Ok(RowInfo {
                id: r.get(0)?,
                key: r.get(1)?,
                visible: r.get::<_, i64>(2)? != 0,
            })
        },
    )
}

pub(super) struct LinkSummary {
    pub(super) edges: i64,
    pub(super) edges_total: i64,
    pub(super) orphans: i64,
    pub(super) orphans_total: i64,
    pub(super) dangling: i64,
    pub(super) dangling_total: i64,
    pub(super) components: i64,
    pub(super) components_total: i64,
    pub(super) largest: i64,
    pub(super) largest_total: i64,
}

pub(super) fn link_summary(
    conn: &Connection,
    sides: &Sides,
    rows: &[RowInfo],
) -> Result<LinkSummary> {
    let (edges, edges_total) = sides.count_pair(
        conn,
        "memory_link l JOIN memory m ON m.id = l.from_id",
        "l.to_type = 'memory'",
    )?;
    let visible_orphans_sql = "SELECT count(*) FROM memory m WHERE {vis} \
       AND NOT EXISTS (SELECT 1 FROM memory_link l WHERE l.from_id = m.id AND ( \
             l.to_type <> 'memory' \
             OR l.to_key NOT IN (SELECT key FROM memory) \
             OR l.to_key IN (SELECT key FROM memory WHERE {vis}))) \
       AND NOT EXISTS (SELECT 1 FROM memory_link l JOIN memory r ON r.id = l.from_id \
             WHERE l.to_type = 'memory' AND l.to_key = m.key AND ({vis}))";
    let total_orphans_sql = "SELECT count(*) FROM memory m WHERE {all} \
       AND m.id NOT IN (SELECT from_id FROM memory_link) \
       AND m.key NOT IN (SELECT to_key FROM memory_link WHERE to_type = 'memory')";
    let (orphans, orphans_total) = sides.query_row(
        conn,
        &format!("SELECT ({visible_orphans_sql}), ({total_orphans_sql})"),
        &[],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    let dangling_rows = sides.rows(
        conn,
        "SELECT l.to_key, l.to_type, CASE WHEN {vis} THEN 1 ELSE 0 END \
           FROM memory_link l JOIN memory m ON m.id = l.from_id \
          WHERE ((l.to_type = 'memory' AND l.to_key NOT IN (SELECT key FROM memory)) \
              OR (l.to_type = 'project' AND l.to_key NOT IN (SELECT key FROM project))) \
            AND {all}",
        &[],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let mut visible_dangling = HashSet::new();
    let mut total_dangling = HashSet::new();
    for (to_key, to_type, is_visible) in dangling_rows {
        let pair = (to_key, to_type);
        total_dangling.insert(pair.clone());
        if is_visible != 0 {
            visible_dangling.insert(pair);
        }
    }
    let mut stmt = conn.prepare(
        "SELECT l.to_key, l.to_type FROM project_link l
           JOIN project p ON p.key = l.project_key
          WHERE ((l.to_type = 'memory' AND l.to_key NOT IN (SELECT key FROM memory))
              OR (l.to_type = 'project' AND l.to_key NOT IN (SELECT key FROM project)))",
    )?;
    let project_rows =
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in project_rows {
        let pair = row?;
        total_dangling.insert(pair.clone());
        visible_dangling.insert(pair);
    }
    let edges_rows = sides.rows(
        conn,
        "SELECT l.from_id, l.to_key, CASE WHEN {vis} THEN 1 ELSE 0 END \
           FROM memory_link l JOIN memory m ON m.id = l.from_id \
          WHERE l.to_type = 'memory' AND {all}",
        &[],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let (components, largest, components_total, largest_total) =
        component_summaries(rows, &edges_rows);
    Ok(LinkSummary {
        edges,
        edges_total,
        orphans,
        orphans_total,
        dangling: visible_dangling.len() as i64,
        dangling_total: total_dangling.len() as i64,
        components,
        components_total,
        largest,
        largest_total,
    })
}

pub(super) fn component_summaries(
    rows: &[RowInfo],
    edges: &[(i64, String, i64)],
) -> (i64, i64, i64, i64) {
    let mut pos: HashMap<i64, usize> = HashMap::new();
    let mut by_key: HashMap<&str, usize> = HashMap::new();
    let mut visible_keys: HashMap<&str, usize> = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        pos.insert(row.id, i);
        by_key.insert(row.key.as_str(), i);
        if row.visible {
            visible_keys.insert(row.key.as_str(), i);
        }
    }
    let mut parent_all: Vec<usize> = (0..rows.len()).collect();
    let mut parent_vis: Vec<usize> = (0..rows.len()).collect();
    for (from_id, to_key, is_visible) in edges {
        let Some(&from_idx) = pos.get(from_id) else {
            continue;
        };
        if let Some(&to_idx) = by_key.get(to_key.as_str()) {
            union(&mut parent_all, from_idx, to_idx);
        }
        if *is_visible != 0
            && rows[from_idx].visible
            && let Some(&to_idx) = visible_keys.get(to_key.as_str())
        {
            union(&mut parent_vis, from_idx, to_idx);
        }
    }
    let mut sizes_all: HashMap<usize, i64> = HashMap::new();
    let mut sizes_vis: HashMap<usize, i64> = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        let root = find(&mut parent_all, i);
        *sizes_all.entry(root).or_default() += 1;
        if row.visible {
            let root = find(&mut parent_vis, i);
            *sizes_vis.entry(root).or_default() += 1;
        }
    }
    let summarize = |sizes: &HashMap<usize, i64>| -> (i64, i64) {
        let mut components = 0;
        let mut largest = 0;
        for &size in sizes.values() {
            if size >= 2 {
                components += 1;
            }
            largest = largest.max(size);
        }
        (components, largest)
    };
    let (components, largest) = summarize(&sizes_vis);
    let (components_total, largest_total) = summarize(&sizes_all);
    (components, largest, components_total, largest_total)
}

pub(super) struct CitationResult {
    pub(super) top: Vec<(String, i64)>,
    pub(super) total: i64,
    pub(super) tail: i64,
    pub(super) unresolved: i64,
    pub(super) distribution: CitedDistribution,
}

pub(super) struct CitationSummary {
    pub(super) visible: CitationResult,
    pub(super) total: CitationResult,
}

pub(super) fn summarize_citations(keys: &[&str], inbound: &HashMap<String, i64>) -> CitationResult {
    let visible: HashSet<&str> = keys.iter().copied().collect();
    let mut distribution = CitedDistribution::default();
    let mut ranked: Vec<(String, i64)> = Vec::new();
    for key in keys {
        let count = inbound.get(*key).copied().unwrap_or(0);
        match count {
            0 => distribution.zero += 1,
            1 => distribution.one += 1,
            2..=5 => distribution.two_to_five += 1,
            _ => distribution.six_plus += 1,
        }
        if count > 0 {
            ranked.push(((*key).to_string(), count));
        }
    }
    let unresolved: i64 = inbound
        .iter()
        .filter(|(key, _)| !visible.contains(key.as_str()))
        .map(|(_, count)| *count)
        .sum();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: i64 = ranked.iter().map(|(_, count)| count).sum();
    ranked.truncate(TOP_CITED);
    let top_total: i64 = ranked.iter().map(|(_, count)| count).sum();
    CitationResult {
        top: ranked,
        total,
        tail: total - top_total,
        unresolved,
        distribution,
    }
}

pub(super) fn citation_summary(
    conn: &Connection,
    sides: &Sides,
    rows: &[RowInfo],
) -> Result<CitationSummary> {
    let inbound_rows = sides.rows(
        conn,
        "SELECT l.to_key, CASE WHEN {vis} THEN 1 ELSE 0 END, count(*) \
           FROM memory_link l JOIN memory m ON m.id = l.from_id \
          WHERE l.to_type = 'memory' AND {all} \
          GROUP BY l.to_key, CASE WHEN {vis} THEN 1 ELSE 0 END",
        &[],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let mut visible_inbound: HashMap<String, i64> = HashMap::new();
    let mut total_inbound: HashMap<String, i64> = HashMap::new();
    for (key, is_visible, count) in inbound_rows {
        *total_inbound.entry(key.clone()).or_default() += count;
        if is_visible != 0 {
            *visible_inbound.entry(key).or_default() += count;
        }
    }
    let visible_keys: Vec<&str> = rows
        .iter()
        .filter(|row| row.visible)
        .map(|row| row.key.as_str())
        .collect();
    let all_keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    Ok(CitationSummary {
        visible: summarize_citations(&visible_keys, &visible_inbound),
        total: summarize_citations(&all_keys, &total_inbound),
    })
}

pub(super) struct Rankings {
    pub(super) useful: Vec<(String, i64)>,
    pub(super) unvoted_hot: Vec<(String, i64)>,
}

pub(super) fn useful_rankings(conn: &Connection, sides: &Sides) -> Result<Rankings> {
    let top_useful = sides.rows(
        conn,
        "SELECT key, times_useful FROM memory WHERE times_useful > 0 AND ({vis}) \
          ORDER BY times_useful DESC, key LIMIT ?",
        &[(TOP_USEFUL as i64).into()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let unvoted_hot = sides.rows(
        conn,
        "SELECT key, visits FROM memory WHERE times_useful = 0 AND visits >= ? AND ({vis}) \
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
    pub(super) count_total: i64,
    pub(super) bytes: i64,
    pub(super) bytes_total: i64,
    pub(super) orphans: i64,
    pub(super) project_versions: i64,
    pub(super) project_version_bytes: i64,
    pub(super) fts_rows: i64,
    pub(super) fts_bytes: i64,
}

pub(super) fn version_summary(conn: &Connection, sides: &Sides) -> Result<VersionSummary> {
    let (count, count_total, bytes, bytes_total) = sides.query_row(
        conn,
        "SELECT \
            coalesce(sum(CASE WHEN v.type = 'memory' AND m.id IS NOT NULL AND ({vis}) THEN 1 ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN v.type = 'memory' THEN 1 ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN v.type = 'memory' AND m.id IS NOT NULL AND ({vis}) THEN length(v.content) ELSE 0 END), 0), \
            coalesce(sum(CASE WHEN v.type = 'memory' THEN length(v.content) ELSE 0 END), 0) \
           FROM memory_version v LEFT JOIN memory m ON m.key = v.key AND v.type = 'memory'",
        &[],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let orphans: i64 = conn.query_row(
        "SELECT count(*) FROM ( \
           SELECT DISTINCT v.type, v.key FROM memory_version v \
             LEFT JOIN memory m ON m.key = v.key AND v.type = 'memory' \
             LEFT JOIN project p ON p.key = v.key AND v.type = 'project' \
            WHERE (v.type = 'memory' AND m.id IS NULL) \
               OR (v.type = 'project' AND p.key IS NULL))",
        [],
        |r| r.get(0),
    )?;
    let (project_versions, project_version_bytes) = conn.query_row(
        "SELECT count(*), COALESCE(sum(length(content)), 0) FROM memory_version \
          WHERE type = 'project'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (fts_rows, fts_bytes) = crate::store::version::fts_count(conn)?;
    Ok(VersionSummary {
        count,
        count_total,
        bytes,
        bytes_total,
        orphans,
        project_versions,
        project_version_bytes,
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
