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
use crate::store::audience;
use crate::store::{self, Memory};

type Candidate = (i64, Option<f32>);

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
    pub in_preload: bool,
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
    pub in_preload: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Key,
    Via,
    Title,
    Tags,
    Chars,
    Distance,
    Score,
    Visits,
    TimesUseful,
    Created,
    Updated,
    Versions,
    InLinks,
    OutLinks,
    InPreload,
}

impl Field {
    pub const ALL: [Field; 15] = [
        Field::Key,
        Field::Via,
        Field::Title,
        Field::Tags,
        Field::Chars,
        Field::Distance,
        Field::Score,
        Field::Visits,
        Field::TimesUseful,
        Field::Created,
        Field::Updated,
        Field::Versions,
        Field::InLinks,
        Field::OutLinks,
        Field::InPreload,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Field::Key => "key",
            Field::Via => "via",
            Field::Title => "title",
            Field::Tags => "tags",
            Field::Chars => "chars",
            Field::Distance => "distance",
            Field::Score => "score",
            Field::Visits => "visits",
            Field::TimesUseful => "times_useful",
            Field::Created => "created",
            Field::Updated => "updated",
            Field::Versions => "versions",
            Field::InLinks => "in_links",
            Field::OutLinks => "out_links",
            Field::InPreload => "in_preload",
        }
    }

    pub fn is_usage(self) -> bool {
        matches!(
            self,
            Field::Visits
                | Field::TimesUseful
                | Field::Created
                | Field::Updated
                | Field::Versions
                | Field::InLinks
                | Field::OutLinks
                | Field::InPreload
        )
    }

    pub fn parse(s: &str) -> Option<Field> {
        Field::ALL.into_iter().find(|f| f.name() == s)
    }
}

#[derive(Debug, Clone)]
pub struct Fields(Vec<Field>);

impl Fields {
    pub fn key_only() -> Self {
        Self::selection(Vec::new())
    }

    pub fn selection(wanted: impl IntoIterator<Item = Field>) -> Self {
        let wanted: Vec<Field> = wanted.into_iter().collect();
        Self(
            Field::ALL
                .into_iter()
                .filter(|f| matches!(f, Field::Key | Field::Via) || wanted.contains(f))
                .collect(),
        )
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.0.iter().map(|f| f.name())
    }

    pub fn wants_usage(&self) -> bool {
        self.0.iter().any(|f| f.is_usage())
    }

    pub fn row(&self, h: &Hit) -> serde_json::Value {
        serde_json::Value::Array(self.0.iter().map(|f| self.value(h, *f)).collect())
    }

    fn value(&self, h: &Hit, f: Field) -> serde_json::Value {
        match f {
            Field::Key => serde_json::json!(h.key),
            Field::Via => serde_json::json!(h.via.name()),
            Field::Title => serde_json::json!(h.title),
            Field::Tags => serde_json::json!(h.tags),
            Field::Chars => serde_json::json!(h.chars),
            Field::Distance => serde_json::json!(h.distance.map(crate::wire::wire_distance)),
            Field::Score => serde_json::json!(h.score),
            Field::Visits => serde_json::json!(h.usage.as_ref().map(|u| u.visits)),
            Field::TimesUseful => serde_json::json!(h.usage.as_ref().map(|u| u.times_useful)),
            Field::Created => serde_json::json!(h.usage.as_ref().map(|u| &u.created)),
            Field::Updated => serde_json::json!(h.usage.as_ref().map(|u| &u.updated)),
            Field::Versions => serde_json::json!(h.usage.as_ref().map(|u| u.versions)),
            Field::InLinks => serde_json::json!(h.usage.as_ref().map(|u| u.in_links)),
            Field::OutLinks => serde_json::json!(h.usage.as_ref().map(|u| u.out_links)),
            Field::InPreload => serde_json::json!(h.usage.as_ref().map(|u| u.in_preload)),
        }
    }
}

pub fn run(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    reader: &audience::Reader,
    q: &Query,
) -> Result<Bundle> {
    let (mut phrase, mut lexical, mut lex_scores) = read_legs(conn, embedder, q)?;
    let visible = reader.visible_ids(conn)?;
    hide_invisible(&mut phrase, &mut lexical, &mut lex_scores, &visible);

    let semantic_ids = ids_of(&phrase);
    let lexical_ids = ids_of(&lexical);
    let keep = keep_filter(conn, q)?;
    retain_legs(&mut phrase, &mut lexical, &mut lex_scores, &keep);

    let mut ordered = rank(conn, q, &phrase, &lexical)?;
    ordered.retain(|(id, _)| !hidden(&visible, id));
    ordered.retain(|(id, _)| keep.admits(id));
    refuse_status(q)?;

    let mut meta = SearchMeta {
        max_distance: q.max_distance,
        semantic_candidates: semantic_ids.len(),
        lexical_candidates: lexical_ids.len(),
        predicates: Vec::new(),
        truncated: false,
        total: None,
    };
    let predicate_fired = apply_predicates(conn, q, &mut ordered, &mut meta.predicates)?;
    if q.semantic_only {
        ordered.retain(|(id, _)| semantic_ids.contains(id));
    }
    let listable = q.semantic_only || phrase.is_some() || lexical.is_some() || predicate_fired;
    cut_listing(&mut ordered, q.k, listable, &mut meta);

    let labels = Labels {
        semantic: &semantic_ids,
        lexical: &lexical_ids,
        scores: &lex_scores,
    };
    let mut hits = hits_from(conn, reader, &ordered, usize::MAX, &labels)?;

    let cap = q.k.max(1);
    let mut semantic_rows = match &phrase {
        Some(p) => Some(hits_from(conn, reader, p, cap, &labels)?),
        None => None,
    };
    let mut lexical_rows = match &lexical {
        Some(l) => Some(hits_from(conn, reader, l, cap, &labels)?),
        None => None,
    };

    if q.usage {
        hydrate_bundle(conn, &mut hits, &mut semantic_rows, &mut lexical_rows)?;
    }

    let neighbors = if q.expand > 0 {
        expand(conn, &hits, q.expand, &visible)?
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

#[allow(clippy::type_complexity)]
fn read_legs(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    q: &Query,
) -> Result<(
    Option<Vec<Candidate>>,
    Option<Vec<Candidate>>,
    HashMap<i64, f64>,
)> {
    let phrase = phrase_ids(conn, embedder, q)?;
    let (lexical, scores) = match phrase_ids_lexical(conn, q)? {
        Some((ids, scores)) => (Some(ids), scores),
        None => (None, HashMap::new()),
    };
    Ok((phrase, lexical, scores))
}

fn hidden(visible: &Option<HashSet<i64>>, id: &i64) -> bool {
    visible.as_ref().is_some_and(|v| !v.contains(id))
}

fn hide_invisible(
    phrase: &mut Option<Vec<Candidate>>,
    lexical: &mut Option<Vec<Candidate>>,
    scores: &mut HashMap<i64, f64>,
    visible: &Option<HashSet<i64>>,
) {
    if let Some(p) = phrase.as_mut() {
        p.retain(|(id, _)| !hidden(visible, id));
    }
    if let Some(l) = lexical.as_mut() {
        l.retain(|(id, _)| !hidden(visible, id));
    }
    scores.retain(|id, _| !hidden(visible, id));
}

fn ids_of(leg: &Option<Vec<Candidate>>) -> HashSet<i64> {
    leg.iter().flatten().map(|(id, _)| *id).collect()
}

struct Keep {
    structured: Option<HashSet<i64>>,
    pattern: Option<HashSet<i64>>,
}

impl Keep {
    fn admits(&self, id: &i64) -> bool {
        self.structured.as_ref().is_none_or(|s| s.contains(id))
            && self.pattern.as_ref().is_none_or(|s| s.contains(id))
    }
}

fn keep_filter(conn: &Connection, q: &Query) -> Result<Keep> {
    Ok(Keep {
        structured: filter_set(conn, q)?,
        pattern: lexical_set(conn, q)?,
    })
}

fn retain_legs(
    phrase: &mut Option<Vec<Candidate>>,
    lexical: &mut Option<Vec<Candidate>>,
    scores: &mut HashMap<i64, f64>,
    keep: &Keep,
) {
    if let Some(p) = phrase.as_mut() {
        p.retain(|(id, _)| keep.admits(id));
    }
    if let Some(l) = lexical.as_mut() {
        l.retain(|(id, _)| keep.admits(id));
    }
    scores.retain(|id, _| keep.admits(id));
}

fn rank(
    conn: &Connection,
    q: &Query,
    phrase: &Option<Vec<Candidate>>,
    lexical: &Option<Vec<Candidate>>,
) -> Result<Vec<Candidate>> {
    Ok(match (phrase, lexical) {
        (Some(p), _) if q.semantic_only => p.clone(),
        (Some(p), Some(l)) => fuse(p, l),
        (Some(p), None) => p.clone(),
        (None, Some(l)) => l.clone(),
        (None, None) => all_ranked(conn)?,
    })
}

fn refuse_status(q: &Query) -> Result<()> {
    if q.status.is_some() {
        return Err(crate::error::Error::Invalid(
            "`status` filters PROJECTS: this search is over memories. Use `project_list` with \
             `status`, or drop the parameter — it is not applied here."
                .into(),
        ));
    }
    Ok(())
}

fn apply_predicates(
    conn: &Connection,
    q: &Query,
    ordered: &mut Vec<Candidate>,
    applied: &mut Vec<String>,
) -> Result<bool> {
    let Some(set) = predicate_set(conn, q, applied)? else {
        return Ok(false);
    };
    ordered.retain(|(id, _)| set.contains(id));
    Ok(true)
}

/// The single cut: after the hidden, keep and predicate filters. `total` is
/// the count the reader can see; `truncated` is that count against `k`.
/// Enumerating listings (tags-only, pattern-only) are never cut and stay false.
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

/// Which legs found a row, and what the lexical leg scored it. One value so
/// every hit is labelled from the same two sets.
struct Labels<'a> {
    semantic: &'a HashSet<i64>,
    lexical: &'a HashSet<i64>,
    scores: &'a HashMap<i64, f64>,
}

impl Labels<'_> {
    fn via(&self, id: i64) -> Via {
        match (self.semantic.contains(&id), self.lexical.contains(&id)) {
            (true, true) => Via::Both,
            (true, false) => Via::Semantic,
            (false, true) => Via::Lexical,
            (false, false) => Via::Listing,
        }
    }

    fn score(&self, id: &i64) -> Option<f64> {
        self.scores.get(id).copied()
    }
}

fn hits_from(
    conn: &Connection,
    reader: &audience::Reader,
    ids: &[Candidate],
    cap: usize,
    labels: &Labels,
) -> Result<Vec<Hit>> {
    let now = store::clock::now(conn)?;
    let mut out = Vec::with_capacity(ids.len().min(cap));
    for (id, distance) in ids.iter().take(cap) {
        let Some(mem) = store::get_by_id(conn, *id)? else {
            continue;
        };
        if !reader.sees_live(&mem.audience, mem.keep_until.as_deref(), &now) {
            continue;
        }
        let chars = embedded_len(&mem);
        out.push(Hit {
            id: *id,
            via: labels.via(*id),
            key: mem.key,
            title: mem.title,
            tags: mem.tags,
            chars,
            distance: *distance,
            score: labels.score(id),
            usage: None,
        });
    }
    Ok(out)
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
    // #273's `out_links` counts MEMORY targets, symmetric with `in_links` (which is memory-only).
    // A `[[prj:…]]` link is a project edge, not a memory degree.
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.visits, m.times_useful, m.created, m.updated,
                (SELECT count(*) FROM memory_version v
                  WHERE v.type = 'memory' AND v.key = m.key) AS versions,
                (SELECT count(DISTINCT l.from_id) FROM memory_link l
                  WHERE l.to_key = m.key AND l.to_type = 'memory') AS in_links,
                (SELECT count(DISTINCT l.to_key) FROM memory_link l
                  WHERE l.from_id = m.id AND l.to_type = 'memory') AS out_links,
                EXISTS(SELECT 1 FROM project p
                        WHERE (',' || p.mem_preload || ',') LIKE '%,' || m.key || ',%') AS in_preload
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
                out_links: r.get(7)?,
                // ★ The LIKE interpolates `m.key`, which looks like the classic wildcard bug and
                // is not: keys are slugified to `[a-z0-9-]` at write time, so `%` and `_` cannot
                // appear. The stored preload list is comma-separated with no spaces.
                in_preload: r.get::<_, i64>(8)? != 0,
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
        preload_predicate(conn, q)?,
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
          WHERE m.id NOT IN (SELECT from_id FROM memory_link)
            AND m.key NOT IN (SELECT to_key FROM memory_link WHERE to_type = 'memory')",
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

fn preload_predicate(conn: &Connection, q: &Query) -> Result<Option<Predicate>> {
    if !q.in_preload {
        return Ok(None);
    }
    let ids = sql_ids(
        conn,
        "SELECT m.id FROM memory m WHERE EXISTS(
             SELECT 1 FROM project p
              WHERE (',' || p.mem_preload || ',') LIKE '%,' || m.key || ',%')",
        &[],
    )?;
    Ok(Some(("in_preload", ids)))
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
    sql_ids(
        conn,
        &format!(
            "SELECT m.id FROM memory m
              WHERE (SELECT count(DISTINCT l.from_id) FROM memory_link l
                      WHERE l.to_key = m.key AND l.to_type = 'memory') {cmp} ?1"
        ),
        &[n.into()],
    )
}

fn out_link_ids(conn: &Connection, cmp: &str, n: i64) -> Result<HashSet<i64>> {
    sql_ids(
        conn,
        &format!(
            "SELECT m.id FROM memory m
              WHERE (SELECT count(DISTINCT l.to_key) FROM memory_link l
                      WHERE l.from_id = m.id) {cmp} ?1"
        ),
        &[n.into()],
    )
}

#[allow(clippy::type_complexity)]
fn phrase_ids_lexical(
    conn: &Connection,
    q: &Query,
) -> Result<Option<(Vec<Candidate>, std::collections::HashMap<i64, f64>)>> {
    let Some(text) = q.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let want = (q.k.max(1) * 4).max(50);
    let hits = index::fts::search(conn, text, want)?;
    if hits.is_empty() {
        return Ok(Some((Vec::new(), std::collections::HashMap::new())));
    }
    let scores: std::collections::HashMap<i64, f64> = hits.iter().map(|h| (h.id, h.bm25)).collect();
    Ok(Some((
        hits.into_iter().map(|h| (h.id, None)).collect(),
        scores,
    )))
}

fn fuse(vector: &[Candidate], lexical: &[(i64, Option<f32>)]) -> Vec<Candidate> {
    const K: f32 = 60.0;
    let mut score: std::collections::HashMap<i64, (f32, Option<f32>)> =
        std::collections::HashMap::new();
    for (rank, (id, distance)) in vector.iter().enumerate() {
        score.insert(*id, (1.0 / (K + rank as f32), *distance));
    }
    for (rank, (id, _)) in lexical.iter().enumerate() {
        let add = 1.0 / (K + rank as f32);
        score
            .entry(*id)
            .and_modify(|(s, _)| *s += add)
            .or_insert((add, None));
    }
    let mut out: Vec<(i64, f32, Option<f32>)> =
        score.into_iter().map(|(id, (s, d))| (id, s, d)).collect();
    out.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.2.unwrap_or(f32::MAX)
                    .partial_cmp(&b.2.unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.0.cmp(&b.0))
    });
    out.into_iter().map(|(id, _, d)| (id, d)).collect()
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

fn all_ranked(conn: &Connection) -> Result<Vec<(i64, Option<f32>)>> {
    let mut stmt = conn.prepare("SELECT id FROM memory ORDER BY key")?;
    let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push((row?, None));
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
            .map(|(id, d)| (id, Some(d)))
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

pub fn expand(
    conn: &Connection,
    seeds: &[Hit],
    hops: u8,
    visible: &Option<HashSet<i64>>,
) -> Result<Vec<Neighbor>> {
    let mut visited: HashSet<i64> = seeds.iter().map(|h| h.id).collect();
    let mut frontier: Vec<(i64, String)> = seeds.iter().map(|h| (h.id, h.key.clone())).collect();
    let mut out = Vec::new();

    for hop in 1..=hops.max(1) {
        frontier = expand_frontier(conn, &frontier, hop, &mut visited, &mut out, visible)?;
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
    visible: &Option<HashSet<i64>>,
) -> Result<Vec<(i64, String)>> {
    let mut next = Vec::new();
    for (id, key) in frontier {
        for (nid, nkey) in adjacent(conn, *id, key)? {
            if visible.as_ref().is_some_and(|v| !v.contains(&nid)) {
                continue;
            }
            if !visited.insert(nid) {
                continue;
            }
            let Some(mut memory) = store::get_by_id(conn, nid)? else {
                continue;
            };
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

fn adjacent(conn: &Connection, id: i64, key: &str) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.key FROM memory_link l JOIN memory m ON m.key = l.to_key
          WHERE l.from_id = ?1 AND l.to_type = 'memory'
         UNION
         SELECT m.id, m.key FROM memory_link l JOIN memory m ON m.id = l.from_id
          WHERE l.to_key = ?2 AND l.to_type = 'memory'",
    )?;
    let rows = stmt.query_map(rusqlite::params![id, key], |r| Ok((r.get(0)?, r.get(1)?)))?;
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

    #[test]
    fn rrf_rewards_a_row_both_legs_found() {
        let vector: Vec<Candidate> = vec![(1, Some(0.10)), (2, Some(0.20))];
        let lexical: Vec<Candidate> = vec![(2, None), (3, None)];
        let out = fuse(&vector, &lexical);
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
        let out = fuse(&vector, &lexical);
        let ids: Vec<i64> = out.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&1) && ids.contains(&2), "{ids:?}");
    }

    #[test]
    fn fuse_keeps_the_whole_union_and_leaves_the_cut_to_run() {
        let vector: Vec<Candidate> = (0..20).map(|i| (i, Some(i as f32))).collect();
        let out = fuse(&vector, &[]);
        assert_eq!(
            out.len(),
            20,
            "fuse returns the whole union; the cut to k belongs to run()"
        );
    }
}
