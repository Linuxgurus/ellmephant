pub mod lexical;

pub use lexical::MatchMode;

pub const SNIPPET_CHARS: usize = 280;

pub fn snippet(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::embed::{Embedder, projection};
use crate::error::{Error, Result};
use crate::index;
use crate::store::{self, Memory};

/// One row across both search legs: `semantic` is the vector distance, `lexical`
/// marks the word leg with its f32 score, and `score` keeps the exact BM25 value.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    id: i64,
    semantic: Option<f32>,
    lexical: Option<f32>,
    score: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: Option<String>,
    pub pattern: Option<String>,
    pub mode: MatchMode,
    pub k: usize,
    pub max_distance: Option<f32>,
    pub semantic_only: bool,
    pub expand: u8,
    pub tags: Vec<String>,
    pub min_chars: Option<usize>,
    pub max_chars: Option<usize>,
    pub created_after: Option<String>,
    pub created_before: Option<String>,
    pub updated_after: Option<String>,
    pub updated_before: Option<String>,
    pub key: Option<String>,
    pub key_prefix: bool,
    pub orphans: bool,
    pub untagged: bool,
    pub never_voted: bool,
    pub never_edited: bool,
    pub min_votes: Option<i64>,
    pub max_votes: Option<i64>,
    pub min_in_links: Option<i64>,
    pub max_in_links: Option<i64>,
    pub min_out_links: Option<i64>,
    pub max_out_links: Option<i64>,
    pub min_age_days: Option<u32>,
    pub title: Option<String>,
    pub status: Option<String>,
    /// Return the usage/degree counters beside each hit (a caller asked for one of them).
    pub usage: bool,
}

impl Query {
    fn has_structured(&self) -> bool {
        !self.tags.is_empty()
            || self.min_chars.is_some()
            || self.max_chars.is_some()
            || self.created_after.is_some()
            || self.created_before.is_some()
            || self.updated_after.is_some()
            || self.updated_before.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Semantic,
    Lexical,
    Both,
    Listing,
}

impl Via {
    pub fn name(self) -> &'static str {
        match self {
            Via::Semantic => "semantic",
            Via::Lexical => "lexical",
            Via::Both => "both",
            Via::Listing => "listing",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub visits: i64,
    pub times_useful: i64,
    pub created: String,
    pub updated: String,
    pub versions: i64,
    pub in_links: i64,
    pub out_links: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    #[serde(skip)]
    pub id: i64,
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub chars: usize,
    pub via: Via,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Neighbor {
    pub hop: u8,
    pub via: String,
    pub memory: Memory,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Bundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<Vec<Hit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexical: Option<Vec<Hit>>,
    pub hits: Vec<Hit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub neighbors: Vec<Neighbor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchMeta>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchMeta {
    pub max_distance: Option<f32>,
    pub semantic_candidates: usize,
    pub lexical_candidates: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predicates: Vec<String>,
    /// The listing was cut to `k`; more rows matched than were returned.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    /// Rows that matched before the cut, known only where the cut is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
}

pub fn run(conn: &Connection, embedder: Option<&dyn Embedder>, q: &Query) -> Result<Bundle> {
    let legs = legs(conn, embedder, q)?;
    let mut meta = SearchMeta {
        max_distance: q.max_distance,
        semantic_candidates: leg_count(&legs.semantic),
        lexical_candidates: leg_count(&legs.lexical),
        predicates: Vec::new(),
        truncated: false,
        total: None,
    };
    let structured = filter_set(conn, q)?;
    let pattern = lexical_set(conn, q)?;
    refuse_status(q)?;
    let predicates = predicate_set(conn, q, &mut meta.predicates)?;
    let listable = q.semantic_only
        || legs.semantic.is_some()
        || legs.lexical.is_some()
        || predicates.is_some();
    let scope = Scope {
        structured,
        pattern,
        predicates,
    };
    let filtered = filter_legs(legs, q, &scope);
    let mut ordered = rank(&filtered, q);
    cut_listing(&mut ordered, q.k, listable, &mut meta);

    let now = store::clock::now(conn)?;
    let hydrator = Hydrator { conn, now: &now };
    let (mut hits, mut semantic_rows, mut lexical_rows) =
        hydrator.initial(&filtered, &ordered, q.k.max(1))?;
    if q.usage {
        hydrate_bundle(conn, &mut hits, &mut semantic_rows, &mut lexical_rows)?;
    }
    let neighbors = if q.expand > 0 {
        expand(conn, &hits, q.expand)?
    } else {
        Vec::new()
    };
    Ok(Bundle {
        semantic: semantic_rows,
        lexical: lexical_rows,
        hits,
        neighbors,
        search: Some(meta),
    })
}

/// The union of both legs, plus each leg's own rank order (and the key-ordered
/// listing when neither leg ran).
struct Legs {
    candidates: HashMap<i64, Candidate>,
    semantic: Option<Vec<i64>>,
    lexical: Option<Vec<i64>>,
    listing: Option<Vec<i64>>,
}

fn legs(conn: &Connection, embedder: Option<&dyn Embedder>, q: &Query) -> Result<Legs> {
    let phrase = phrase_ids(conn, embedder, q)?;
    let lexical = phrase_ids_lexical(conn, q)?;
    let mut candidates = HashMap::new();
    let semantic = phrase.map(|rows| {
        rows.into_iter()
            .map(|row| {
                let id = row.id;
                candidates.insert(id, row);
                id
            })
            .collect::<Vec<_>>()
    });
    let lexical = lexical.map(|rows| {
        rows.into_iter()
            .map(|row| {
                let id = row.id;
                candidates
                    .entry(id)
                    .and_modify(|existing| {
                        existing.lexical = row.lexical;
                        existing.score = row.score;
                    })
                    .or_insert(row);
                id
            })
            .collect::<Vec<_>>()
    });
    let listing = if semantic.is_none() && lexical.is_none() {
        let ids = all_ranked(conn)?;
        for &id in &ids {
            candidates.insert(
                id,
                Candidate {
                    id,
                    semantic: None,
                    lexical: None,
                    score: None,
                },
            );
        }
        Some(ids)
    } else {
        None
    };
    Ok(Legs {
        candidates,
        semantic,
        lexical,
        listing,
    })
}

fn leg_count(order: &Option<Vec<i64>>) -> usize {
    order
        .as_ref()
        .map_or(0, |ids| ids.iter().copied().collect::<HashSet<_>>().len())
}

struct Scope {
    structured: Option<HashSet<i64>>,
    pattern: Option<HashSet<i64>>,
    predicates: Option<HashSet<i64>>,
}

fn admits(c: &Candidate, q: &Query, scope: &Scope) -> bool {
    scope.structured.as_ref().is_none_or(|s| s.contains(&c.id))
        && scope.pattern.as_ref().is_none_or(|s| s.contains(&c.id))
        && scope.predicates.as_ref().is_none_or(|s| s.contains(&c.id))
        && (!q.semantic_only || c.semantic.is_some())
}

struct Filtered {
    map: HashMap<i64, Candidate>,
    semantic: Option<Vec<i64>>,
    lexical: Option<Vec<i64>>,
    listing: Option<Vec<i64>>,
}

fn filter_legs(legs: Legs, q: &Query, scope: &Scope) -> Filtered {
    let keep = |c: &Candidate| admits(c, q, scope);
    let map: HashMap<i64, Candidate> = legs
        .candidates
        .into_iter()
        .filter(|(_, c)| keep(c))
        .collect();
    let retain = |order: Option<Vec<i64>>| {
        order.map(|ids| {
            ids.into_iter()
                .filter(|id| map.contains_key(id))
                .collect::<Vec<_>>()
        })
    };
    Filtered {
        semantic: retain(legs.semantic),
        lexical: retain(legs.lexical),
        listing: retain(legs.listing),
        map,
    }
}

fn ordered_candidates(map: &HashMap<i64, Candidate>, order: &[i64]) -> Vec<Candidate> {
    order.iter().filter_map(|id| map.get(id).copied()).collect()
}

const FUSION_POOL_MIN: usize = 10;
const FUSION_POOL_MAX: usize = 20;
const LEXICAL_KNEE_MIN_KEEP: usize = 3;
const LEXICAL_KNEE_INSPECT: usize = 20;
const RRF_LEXICAL_WEIGHT: f32 = 2.0;

fn fusion_pool(k: usize) -> usize {
    k.max(1)
        .saturating_mul(2)
        .clamp(FUSION_POOL_MIN, FUSION_POOL_MAX)
}

fn lexical_keep(lexical: &[Candidate], cap: usize) -> usize {
    if lexical.is_empty() {
        return 0;
    }
    let inspect = lexical.len().min(LEXICAL_KNEE_INSPECT);
    if inspect < LEXICAL_KNEE_MIN_KEEP {
        return inspect;
    }
    let strengths: Option<Vec<f32>> = lexical[..inspect]
        .iter()
        .map(|c| c.lexical.map(|b| -b).filter(|s| *s > 0.0))
        .collect();
    let Some(strengths) = strengths else {
        return cap.min(lexical.len());
    };
    let mut best_idx = 0usize;
    let mut best_ratio = 0.0f32;
    for i in 0..inspect - 1 {
        let next = strengths[i + 1];
        let ratio = if next > 0.0 {
            strengths[i] / next
        } else {
            f32::INFINITY
        };
        if ratio > best_ratio {
            best_ratio = ratio;
            best_idx = i;
        }
    }
    (best_idx + 1)
        .max(LEXICAL_KNEE_MIN_KEEP)
        .min(cap)
        .min(inspect)
}

fn rank(filtered: &Filtered, q: &Query) -> Vec<Candidate> {
    if q.semantic_only {
        return filtered
            .semantic
            .as_deref()
            .map(|order| ordered_candidates(&filtered.map, order))
            .unwrap_or_default();
    }
    match (&filtered.semantic, &filtered.lexical, &filtered.listing) {
        (Some(semantic_ids), Some(lexical_ids), _) => {
            let semantic = ordered_candidates(&filtered.map, semantic_ids);
            let lexical = ordered_candidates(&filtered.map, lexical_ids);
            let n = fusion_pool(q.k);
            let lexical_n = lexical_keep(&lexical, n);
            let mut out: Vec<Candidate> = fuse(
                &semantic[..semantic.len().min(n)],
                &lexical[..lexical.len().min(lexical_n)],
                RRF_LEXICAL_WEIGHT,
            )
            .into_iter()
            .map(|(c, _)| c)
            .collect();
            let mut seen: HashSet<i64> = out.iter().map(|c| c.id).collect();
            let mut semantic_rest = semantic.iter().skip(n);
            let mut lexical_rest = lexical.iter().skip(lexical_n);
            loop {
                let mut progressed = false;
                if let Some(c) = lexical_rest.next() {
                    progressed = true;
                    if seen.insert(c.id) {
                        out.push(*c);
                    }
                }
                if let Some(c) = semantic_rest.next() {
                    progressed = true;
                    if seen.insert(c.id) {
                        out.push(*c);
                    }
                }
                if !progressed {
                    break;
                }
            }
            out
        }
        (Some(_), None, _) => ordered_candidates(
            &filtered.map,
            filtered.semantic.as_deref().unwrap_or_default(),
        ),
        (None, Some(_), _) => ordered_candidates(
            &filtered.map,
            filtered.lexical.as_deref().unwrap_or_default(),
        ),
        (None, None, Some(order)) => ordered_candidates(&filtered.map, order),
        (None, None, None) => Vec::new(),
    }
}

fn refuse_status(q: &Query) -> Result<()> {
    if q.status.is_some() {
        return Err(crate::error::Error::Invalid(
            "`status` is not a search parameter; project status lives in the `status:<value>` tag."
                .into(),
        ));
    }
    Ok(())
}

/// Cut a listable page at `k.max(1)`, recording `truncated` and `total` only
/// when rows were dropped; enumerating listings pass `listable = false`.
fn cut_listing(ordered: &mut Vec<Candidate>, k: usize, listable: bool, meta: &mut SearchMeta) {
    if !listable {
        return;
    }
    meta.truncated = ordered.len() > k.max(1);
    if meta.truncated {
        meta.total = Some(ordered.len());
    }
    ordered.truncate(k.max(1));
}

#[derive(Clone, Copy)]
enum Leg {
    Fused,
    Semantic,
    Lexical,
}

struct Hydrator<'a> {
    conn: &'a Connection,
    now: &'a str,
}

type Hydrated = (Vec<Hit>, Option<Vec<Hit>>, Option<Vec<Hit>>);

impl Hydrator<'_> {
    fn initial(&self, filtered: &Filtered, ordered: &[Candidate], cap: usize) -> Result<Hydrated> {
        let leg = |order: &Option<Vec<i64>>, which: Leg| -> Result<Option<Vec<Hit>>> {
            let Some(order) = order else {
                return Ok(None);
            };
            let candidates = ordered_candidates(&filtered.map, order);
            Ok(Some(self.rows(&candidates, cap, which)?))
        };
        Ok((
            self.rows(ordered, usize::MAX, Leg::Fused)?,
            leg(&filtered.semantic, Leg::Semantic)?,
            leg(&filtered.lexical, Leg::Lexical)?,
        ))
    }

    fn rows(&self, candidates: &[Candidate], cap: usize, leg: Leg) -> Result<Vec<Hit>> {
        let mut out = Vec::with_capacity(candidates.len().min(cap));
        for candidate in candidates.iter().take(cap) {
            if let Some(hit) = self.hydrate(candidate, leg)? {
                out.push(hit);
            }
        }
        Ok(out)
    }

    fn hydrate(&self, candidate: &Candidate, leg: Leg) -> Result<Option<Hit>> {
        let Some(mem) = store::get_by_id(self.conn, candidate.id)? else {
            return Ok(None);
        };
        if !crate::store::clock::live(mem.keep_until.as_deref(), self.now) {
            return Ok(None);
        }
        let chars = embedded_len(&mem);
        Ok(Some(Hit {
            id: candidate.id,
            via: via(candidate),
            key: mem.key.to_string(),
            title: mem.title,
            tags: mem.tags,
            chars,
            distance: match leg {
                Leg::Lexical => None,
                Leg::Fused | Leg::Semantic => candidate.semantic,
            },
            score: candidate.score,
            usage: None,
        }))
    }
}

fn via(candidate: &Candidate) -> Via {
    match (candidate.semantic.is_some(), candidate.lexical.is_some()) {
        (true, true) => Via::Both,
        (true, false) => Via::Semantic,
        (false, true) => Via::Lexical,
        (false, false) => Via::Listing,
    }
}

fn hydrate_bundle(
    conn: &Connection,
    hits: &mut [Hit],
    semantic: &mut Option<Vec<Hit>>,
    lexical: &mut Option<Vec<Hit>>,
) -> Result<()> {
    hydrate_usage(conn, hits)?;
    if let Some(rows) = semantic.as_mut() {
        hydrate_usage(conn, rows)?;
    }
    if let Some(rows) = lexical.as_mut() {
        hydrate_usage(conn, rows)?;
    }
    Ok(())
}

/// One pass over the hit set: usage, degree and version counters, read from the tables.
/// Reading never writes — unlike `memory_get`, which increments `visits`.
fn hydrate_usage(conn: &Connection, hits: &mut [Hit]) -> Result<()> {
    if hits.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = hits.iter().map(|h| h.id).collect();
    let marks = vec!["?"; ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.visits, m.times_useful, m.created, m.updated,
                (SELECT count(*) FROM memory_version v
                  WHERE v.type = 'memory' AND v.key = m.key) AS versions,
                (SELECT count(DISTINCT CASE WHEN l.a_id = m.id THEN l.b_id ELSE l.a_id END)
                   FROM memory_link l WHERE l.a_id = m.id OR l.b_id = m.id) AS degree
           FROM memory m WHERE m.id IN ({marks})"
    ))?;
    let mut usage = std::collections::HashMap::with_capacity(ids.len());
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            Usage {
                visits: r.get(1)?,
                times_useful: r.get(2)?,
                created: r.get(3)?,
                updated: r.get(4)?,
                versions: r.get(5)?,
                in_links: r.get(6)?,
                out_links: r.get(6)?,
            },
        ))
    })?;
    for row in rows {
        let (id, u) = row?;
        usage.insert(id, u);
    }
    for hit in hits.iter_mut() {
        hit.usage = usage.remove(&hit.id);
    }
    Ok(())
}

type Predicate = (&'static str, HashSet<i64>);

fn predicate_set(
    conn: &Connection,
    q: &Query,
    applied: &mut Vec<String>,
) -> Result<Option<HashSet<i64>>> {
    let found = [
        key_predicate(conn, q)?,
        title_predicate(conn, q)?,
        orphans_predicate(conn, q)?,
        untagged_predicate(conn, q)?,
        never_voted_predicate(conn, q)?,
        never_edited_predicate(conn, q)?,
        min_votes_predicate(conn, q)?,
        max_votes_predicate(conn, q)?,
        min_in_links_predicate(conn, q)?,
        max_in_links_predicate(conn, q)?,
        min_out_links_predicate(conn, q)?,
        max_out_links_predicate(conn, q)?,
        age_predicate(conn, q)?,
    ];
    let mut sets = Vec::new();
    for (name, ids) in found.into_iter().flatten() {
        applied.push(name.to_string());
        sets.push(ids);
    }
    Ok(intersect(sets))
}

fn intersect(mut sets: Vec<HashSet<i64>>) -> Option<HashSet<i64>> {
    let mut out = sets.pop()?;
    for set in sets {
        out.retain(|id| set.contains(id));
    }
    Some(out)
}

fn text_term(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn key_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(key) = text_term(&q.key) else {
        return Ok(None);
    };
    if q.key_prefix {
        let ids = sql_ids(
            conn,
            "SELECT id FROM memory WHERE key LIKE ?1 || '%'",
            &[key.to_string().into()],
        )?;
        return Ok(Some(("key_prefix", ids)));
    }
    let ids = sql_ids(
        conn,
        "SELECT id FROM memory WHERE key = ?1",
        &[key.to_string().into()],
    )?;
    Ok(Some(("key", ids)))
}

fn title_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(title) = text_term(&q.title) else {
        return Ok(None);
    };
    let term = title.replace('%', "\\%").replace('_', "\\_");
    let ids = sql_ids(
        conn,
        "SELECT id FROM memory WHERE title LIKE '%' || ?1 || '%' ESCAPE '\\'",
        &[term.into()],
    )?;
    Ok(Some(("title", ids)))
}

fn orphans_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    if !q.orphans {
        return Ok(None);
    }
    let ids = sql_ids(
        conn,
        "SELECT m.id FROM memory m
          WHERE NOT EXISTS (
            SELECT 1 FROM memory_link l
             WHERE (l.a_id = m.id AND l.b_id IN (SELECT id FROM memory WHERE keep_until IS NULL OR keep_until > datetime('now')))
                OR (l.b_id = m.id AND l.a_id IN (SELECT id FROM memory WHERE keep_until IS NULL OR keep_until > datetime('now'))))",
        &[],
    )?;
    Ok(Some(("orphans", ids)))
}

fn untagged_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    if !q.untagged {
        return Ok(None);
    }
    let ids = sql_ids(conn, "SELECT id FROM memory WHERE tags = ''", &[])?;
    Ok(Some(("untagged", ids)))
}

fn never_voted_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    if !q.never_voted {
        return Ok(None);
    }
    let ids = sql_ids(conn, "SELECT id FROM memory WHERE times_useful = 0", &[])?;
    Ok(Some(("never_voted", ids)))
}

fn never_edited_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    if !q.never_edited {
        return Ok(None);
    }
    let ids = sql_ids(
        conn,
        "SELECT m.id FROM memory m
          WHERE NOT EXISTS (SELECT 1 FROM memory_version v
                             WHERE v.type = 'memory' AND v.key = m.key)",
        &[],
    )?;
    Ok(Some(("never_edited", ids)))
}

fn min_votes_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(min) = q.min_votes else {
        return Ok(None);
    };
    let ids = sql_ids(
        conn,
        "SELECT id FROM memory WHERE times_useful >= ?1",
        &[min.into()],
    )?;
    Ok(Some(("min_votes", ids)))
}

fn max_votes_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(max) = q.max_votes else {
        return Ok(None);
    };
    let ids = sql_ids(
        conn,
        "SELECT id FROM memory WHERE times_useful <= ?1",
        &[max.into()],
    )?;
    Ok(Some(("max_votes", ids)))
}

fn min_in_links_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(min) = q.min_in_links else {
        return Ok(None);
    };
    Ok(Some(("min_in_links", in_link_ids(conn, ">=", min)?)))
}

fn max_in_links_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(max) = q.max_in_links else {
        return Ok(None);
    };
    Ok(Some(("max_in_links", in_link_ids(conn, "<=", max)?)))
}

fn min_out_links_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(min) = q.min_out_links else {
        return Ok(None);
    };
    Ok(Some(("min_out_links", out_link_ids(conn, ">=", min)?)))
}

fn max_out_links_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(max) = q.max_out_links else {
        return Ok(None);
    };
    Ok(Some(("max_out_links", out_link_ids(conn, "<=", max)?)))
}

fn age_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    let Some(days) = q.min_age_days else {
        return Ok(None);
    };
    let ids = sql_ids(
        conn,
        "SELECT id FROM memory WHERE julianday('now') - julianday(created) >= ?1",
        &[i64::from(days).into()],
    )?;
    Ok(Some(("min_age_days", ids)))
}

fn sql_ids(conn: &Connection, sql: &str, binds: &[rusqlite::types::Value]) -> Result<HashSet<i64>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<i64>>>()?)
}

fn in_link_ids(conn: &Connection, cmp: &str, n: i64) -> Result<HashSet<i64>> {
    degree_ids(conn, cmp, n)
}

fn out_link_ids(conn: &Connection, cmp: &str, n: i64) -> Result<HashSet<i64>> {
    degree_ids(conn, cmp, n)
}

fn degree_ids(conn: &Connection, cmp: &str, n: i64) -> Result<HashSet<i64>> {
    sql_ids(
        conn,
        &format!(
            "SELECT m.id FROM memory m
              WHERE (SELECT count(DISTINCT CASE WHEN l.a_id = m.id THEN l.b_id ELSE l.a_id END)
                       FROM memory_link l
                      WHERE (l.a_id = m.id AND l.b_id IN (SELECT id FROM memory WHERE keep_until IS NULL OR keep_until > datetime('now')))
                         OR (l.b_id = m.id AND l.a_id IN (SELECT id FROM memory WHERE keep_until IS NULL OR keep_until > datetime('now')))) {cmp} ?1"
        ),
        &[n.into()],
    )
}

fn phrase_ids_lexical(conn: &Connection, q: &Query) -> Result<Option<Vec<Candidate>>> {
    let Some(text) = q.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let want = (q.k.max(1) * 4).max(50);
    let hits = index::fts::search(conn, text, want)?;
    Ok(Some(
        hits.into_iter()
            .map(|hit| Candidate {
                id: hit.id,
                semantic: None,
                lexical: Some(hit.bm25 as f32),
                score: Some(hit.bm25),
            })
            .collect(),
    ))
}

trait RrfRow: Copy {
    type Fused;
    fn id(self) -> i64;
    fn distance(self) -> Option<f32>;
    fn fused(self, rrf: f32, distance: Option<f32>) -> Self::Fused;
}

impl RrfRow for (i64, Option<f32>) {
    type Fused = (i64, Option<f32>);
    fn id(self) -> i64 {
        self.0
    }
    fn distance(self) -> Option<f32> {
        self.1
    }
    fn fused(self, _rrf: f32, distance: Option<f32>) -> Self::Fused {
        (self.0, distance)
    }
}

impl RrfRow for Candidate {
    type Fused = (Candidate, f32);
    fn id(self) -> i64 {
        self.id
    }
    fn distance(self) -> Option<f32> {
        self.semantic
    }
    fn fused(self, rrf: f32, _distance: Option<f32>) -> Self::Fused {
        (self, rrf)
    }
}

fn fuse<T: RrfRow>(vector: &[T], lexical: &[T], lexical_weight: f32) -> Vec<T::Fused> {
    const K: f32 = 60.0;
    let mut score: HashMap<i64, (T, f32, Option<f32>)> = HashMap::new();
    for (rank, row) in vector.iter().enumerate() {
        score.insert(row.id(), (*row, 1.0 / (K + rank as f32), row.distance()));
    }
    for (rank, row) in lexical.iter().enumerate() {
        let add = lexical_weight / (K + rank as f32);
        score
            .entry(row.id())
            .and_modify(|(_, s, _)| *s += add)
            .or_insert((*row, add, None));
    }
    let mut out: Vec<(T, f32, Option<f32>)> = score.into_values().collect();
    out.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.2.unwrap_or(f32::MAX)
                    .partial_cmp(&b.2.unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.0.id().cmp(&b.0.id()))
    });
    out.into_iter()
        .map(|(row, rrf, distance)| row.fused(rrf, distance))
        .collect()
}

fn filter_set(conn: &Connection, q: &Query) -> Result<Option<HashSet<i64>>> {
    if !q.has_structured() {
        return Ok(None);
    }
    let mut set = HashSet::new();
    for mem in store::all(conn)? {
        if passes(&mem, q)
            && let Some(id) = mem.id
        {
            set.insert(id);
        }
    }
    Ok(Some(set))
}

fn lexical_set(conn: &Connection, q: &Query) -> Result<Option<HashSet<i64>>> {
    let Some(pattern) = q
        .pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let matcher = lexical::Matcher::new(pattern, q.mode)?;
    let mut set = HashSet::new();
    for mem in store::all(conn)? {
        if let Some(id) = mem.id
            && matcher.hits(&mem)
        {
            set.insert(id);
        }
    }
    Ok(Some(set))
}

fn passes(mem: &Memory, q: &Query) -> bool {
    if !q.tags.iter().all(|want| {
        crate::store::tags::normalize(want).is_some_and(|want| mem.tags.iter().any(|t| t == &want))
    }) {
        return false;
    }
    let chars = embedded_len(mem);
    if q.min_chars.is_some_and(|min| chars < min) || q.max_chars.is_some_and(|max| chars > max) {
        return false;
    }
    if !within(&q.created_after, &q.created_before, &mem.created)
        || !within(&q.updated_after, &q.updated_before, &mem.updated)
    {
        return false;
    }
    true
}

fn within(after: &Option<String>, before: &Option<String>, value: &str) -> bool {
    after.as_deref().is_none_or(|lo| value >= lo) && before.as_deref().is_none_or(|hi| value <= hi)
}

fn embedded_len(mem: &Memory) -> usize {
    projection::embed_document(&mem.key, &mem.title, &mem.body)
        .chars()
        .count()
}

fn all_ranked(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM memory ORDER BY key")?;
    let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn phrase_ids(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    q: &Query,
) -> Result<Option<Vec<Candidate>>> {
    let Some(text) = q.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let embedder =
        embedder.ok_or_else(|| Error::Config("semantic search needs an embedder".into()))?;
    Ok(Some(
        semantic_ids(conn, embedder, q, text)?
            .into_iter()
            .map(|(id, distance)| Candidate {
                id,
                semantic: Some(distance),
                lexical: None,
                score: None,
            })
            .collect(),
    ))
}

fn semantic_ids(
    conn: &Connection,
    embedder: &dyn Embedder,
    q: &Query,
    text: &str,
) -> Result<Vec<(i64, f32)>> {
    let query_vector = embedder.embed_query(text)?;
    let chunks = index::vec::chunk_count(conn)?;
    if chunks > 0 {
        let pool = if q.semantic_only {
            q.k.max(1)
        } else {
            fusion_pool(q.k)
        };
        let want = (pool.saturating_mul(8)).max(500).min(chunks as usize);
        let hint = index::vec::Knn {
            k: want,
            max_distance: q.max_distance,
        };
        return index::vec::knn_chunks(conn, &query_vector, &hint, Some("memory"));
    }
    let indexed = index::vec::count(conn)?;
    if indexed == 0 {
        let rows: i64 = conn.query_row("SELECT count(*) FROM memory", [], |r| r.get(0))?;
        if rows > 0 {
            return Err(Error::Unavailable(format!(
                "{rows} memory row(s) carry no vector — run `reembed`"
            )));
        }
        return Ok(Vec::new());
    }
    let hint = index::vec::Knn {
        k: indexed.max(1) as usize,
        max_distance: q.max_distance,
    };
    index::vec::knn(conn, &query_vector, &hint, Some("memory"))
}

pub fn expand(conn: &Connection, seeds: &[Hit], hops: u8) -> Result<Vec<Neighbor>> {
    let mut visited: HashSet<i64> = seeds.iter().map(|h| h.id).collect();
    let mut frontier: Vec<(i64, String)> = seeds.iter().map(|h| (h.id, h.key.clone())).collect();
    let mut out = Vec::new();

    for hop in 1..=hops.max(1) {
        frontier = expand_frontier(conn, &frontier, hop, &mut visited, &mut out)?;
        if frontier.is_empty() {
            break;
        }
    }
    Ok(out)
}

fn expand_frontier(
    conn: &Connection,
    frontier: &[(i64, String)],
    hop: u8,
    visited: &mut HashSet<i64>,
    out: &mut Vec<Neighbor>,
) -> Result<Vec<(i64, String)>> {
    let now = store::clock::now(conn)?;
    let mut next = Vec::new();
    for (id, key) in frontier {
        for (nid, nkey) in adjacent(conn, *id)? {
            if !visited.insert(nid) {
                continue;
            }
            let Some(mut memory) = store::get_by_id(conn, nid)? else {
                continue;
            };
            if !store::clock::live(memory.keep_until.as_deref(), &now) {
                continue;
            }
            memory.body = snippet(&memory.body, SNIPPET_CHARS);
            out.push(Neighbor {
                hop,
                via: key.clone(),
                memory,
            });
            next.push((nid, nkey));
        }
    }
    Ok(next)
}

fn adjacent(conn: &Connection, id: i64) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.key FROM memory_link l JOIN memory m ON m.id = l.b_id
          WHERE l.a_id = ?1
         UNION
         SELECT m.id, m.key FROM memory_link l JOIN memory m ON m.id = l.a_id
          WHERE l.b_id = ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_keeps_short_and_truncates_long() {
        assert_eq!(snippet("short", 10), "short");
        assert_eq!(snippet("", 0), "");
        assert_eq!(snippet(&"á".repeat(5), 3), "ááá…");
    }

    #[test]
    fn a_blank_phrase_is_no_constraint() {
        let q = Query {
            text: Some("   ".to_string()),
            pattern: None,
            mode: MatchMode::Literal,
            k: 10,
            max_distance: None,
            semantic_only: false,
            expand: 0,
            tags: Vec::new(),
            min_chars: None,
            max_chars: None,
            created_after: None,
            created_before: None,
            updated_after: None,
            updated_before: None,
            key: None,
            key_prefix: false,
            orphans: false,
            untagged: false,
            title: None,
            status: None,
            ..Query::default()
        };
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        assert!(phrase_ids(&conn, None, &q).unwrap().is_none());
    }
}

#[cfg(test)]
mod fusion_tests {
    use super::*;

    type Candidate = (i64, Option<f32>);

    #[test]
    fn rrf_rewards_a_row_both_legs_found() {
        let vector: Vec<Candidate> = vec![(1, Some(0.10)), (2, Some(0.20))];
        let lexical: Vec<Candidate> = vec![(2, None), (3, None)];
        let out = fuse(&vector, &lexical, 1.0);
        assert_eq!(out[0].0, 2, "the row both legs found wins: {out:?}");
        let a = out.iter().find(|(id, _)| *id == 1).expect("A present");
        assert_eq!(a.1, Some(0.10), "the vector distance is preserved");
        let c = out.iter().find(|(id, _)| *id == 3).expect("C present");
        assert_eq!(c.1, None, "a lexical-only row carries no distance");
    }

    #[test]
    fn rrf_keeps_a_row_only_one_leg_found() {
        let vector: Vec<Candidate> = vec![(1, Some(0.1))];
        let lexical: Vec<Candidate> = vec![(2, None)];
        let out = fuse(&vector, &lexical, 1.0);
        let ids: Vec<i64> = out.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&1) && ids.contains(&2), "{ids:?}");
    }

    #[test]
    fn lexical_weight_can_move_the_fused_order() {
        let vector: Vec<Candidate> = vec![(1, Some(0.1)), (2, Some(0.2))];
        let lexical: Vec<Candidate> = vec![(3, None), (4, None)];
        let equal = fuse(&vector, &lexical, 1.0);
        let weighted = fuse(&vector, &lexical, 2.0);
        let order = |out: &[(i64, Option<f32>)]| out.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        assert_eq!(order(&equal), vec![1, 3, 2, 4]);
        assert_eq!(order(&weighted), vec![3, 4, 1, 2]);
    }

    #[test]
    fn fuse_keeps_the_whole_union_and_leaves_the_cut_to_run() {
        let vector: Vec<Candidate> = (0..20).map(|i| (i, Some(i as f32))).collect();
        let out = fuse(&vector, &[], 1.0);
        assert_eq!(
            out.len(),
            20,
            "fuse returns the whole union; the cut to k belongs to run()"
        );
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn fusion_pool_scales_with_k_and_caps_at_twenty() {
        assert_eq!(fusion_pool(1), 10);
        assert_eq!(fusion_pool(5), 10);
        assert_eq!(fusion_pool(8), 16);
        assert_eq!(fusion_pool(10), 20);
        assert_eq!(fusion_pool(100), 20);
    }

    #[test]
    fn rank_fuses_only_the_capped_pools_and_interleaves_the_remainder() {
        let total = 60i64;
        let mut map = HashMap::new();
        for id in 0..total {
            map.insert(
                id,
                Candidate {
                    id,
                    semantic: Some(0.1),
                    lexical: None,
                    score: None,
                },
            );
        }
        let filtered = Filtered {
            map,
            semantic: Some((0..total).collect()),
            lexical: Some((25..total).collect()),
            listing: None,
        };
        let q = Query {
            k: 5,
            ..Query::default()
        };
        let out = rank(&filtered, &q);
        assert_eq!(
            out.iter().take(24).map(|c| c.id).collect::<Vec<_>>(),
            vec![
                25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 35, 10, 36,
                11
            ]
        );
        assert_eq!(out.len() as i64, total);
    }

    fn lexical_candidate(id: i64, strength: f32) -> Candidate {
        Candidate {
            id,
            semantic: None,
            lexical: Some(-strength),
            score: Some(-strength as f64),
        }
    }

    #[test]
    fn lexical_keep_cuts_after_the_largest_drop() {
        let scores = [28.86, 18.17, 17.52, 16.60, 12.0, 11.0, 10.0];
        let rows: Vec<Candidate> = scores
            .iter()
            .enumerate()
            .map(|(i, s)| lexical_candidate(i as i64, *s))
            .collect();
        assert_eq!(lexical_keep(&rows, 20), 3);
        let slow = [20.85, 17.68, 13.85, 13.24, 11.97, 11.62, 11.0, 10.5];
        let rows: Vec<Candidate> = slow
            .iter()
            .enumerate()
            .map(|(i, s)| lexical_candidate(i as i64, *s))
            .collect();
        assert_eq!(lexical_keep(&rows, 20), 3);
        let gap_late = [21.0, 20.5, 20.0, 19.5, 18.0, 10.0, 9.5, 9.0];
        let rows: Vec<Candidate> = gap_late
            .iter()
            .enumerate()
            .map(|(i, s)| lexical_candidate(i as i64, *s))
            .collect();
        assert_eq!(lexical_keep(&rows, 20), 5);
        assert_eq!(lexical_keep(&rows, 4), 4);
    }

    #[test]
    fn lexical_keep_respects_minimum_cap_and_short_lists() {
        let short: Vec<Candidate> = (0..2)
            .map(|i| lexical_candidate(i, 10.0 - i as f32))
            .collect();
        assert_eq!(lexical_keep(&short, 10), 2);
        let flat: Vec<Candidate> = (0..8).map(|i| lexical_candidate(i, 10.0)).collect();
        assert_eq!(lexical_keep(&flat, 20), 3);
        let missing: Vec<Candidate> = (0..8)
            .map(|i| Candidate {
                id: i,
                semantic: Some(0.1),
                lexical: None,
                score: None,
            })
            .collect();
        assert_eq!(lexical_keep(&missing, 10), 8);
        assert_eq!(lexical_keep(&missing, 4), 4);
    }
}
