use std::collections::{BTreeMap, HashMap};

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::index::vec;

mod facts;
mod signals;
use self::facts::*;
use self::signals::pair_signals;

pub const DEFAULT_MAX_DISTANCE: f32 = 0.05;

const DUPLICATE_OVERLAP: f64 = 0.85;

#[derive(Debug, Clone, Serialize)]
pub struct DupePair {
    pub key_a: String,
    pub title_a: String,
    pub key_b: String,
    pub title_b: String,
    pub distance: f32,
    pub class: Class,
    pub shared_identifiers: Vec<String>,
    pub title_jaccard: f64,
    pub same_mechanism: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Duplicate,
    Series,
    Artifact,
    Contradiction,
    Distinct,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Duplicate => "duplicate",
            Class::Series => "series",
            Class::Artifact => "artifact",
            Class::Contradiction => "contradiction",
            Class::Distinct => "distinct",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanEntry {
    pub keep: String,
    pub absorb: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Refusal {
    pub key_a: String,
    pub key_b: String,
    pub class: Class,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MergePlan {
    pub steps: Vec<PlanEntry>,
    pub refused: Vec<Refusal>,
}

// ── Public find / plan ───────────────────────────────────────────────────────────────────────

pub fn find(conn: &Connection, max_distance: f32, limit: usize) -> Result<Vec<DupePair>> {
    Ok(find_with_facts(conn, max_distance, limit)?.0)
}

struct ActiveChunk<'a> {
    id: i64,
    vector: &'a [f32],
    norm: f32,
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (a_chunks, a_tail) = a.as_chunks::<8>();
    let (b_chunks, b_tail) = b.as_chunks::<8>();
    let mut sums = [0.0f32; 8];
    for (x, y) in a_chunks.iter().zip(b_chunks) {
        for k in 0..8 {
            sums[k] += x[k] * y[k];
        }
    }
    let tail: f32 = a_tail.iter().zip(b_tail).map(|(x, y)| x * y).sum();
    sums.iter().sum::<f32>() + tail
}

fn find_with_facts(
    conn: &Connection,
    max_distance: f32,
    limit: usize,
) -> Result<(Vec<DupePair>, HashMap<String, RowFacts>)> {
    let rows = load_facts(conn)?;
    if rows.len() < 2 {
        return Ok((
            Vec::new(),
            rows.into_values().map(|f| (f.key.clone(), f)).collect(),
        ));
    }
    let chunks = vec::chunk_vectors(conn)?;
    let total_chunks = vec::chunk_count(conn)?.max(0) as usize;
    if chunks.is_empty() || total_chunks < 2 {
        return Ok((
            Vec::new(),
            rows.into_values().map(|f| (f.key.clone(), f)).collect(),
        ));
    }
    let active: Vec<ActiveChunk<'_>> = chunks
        .iter()
        .filter(|(id, _)| rows.contains_key(id))
        .map(|(id, vector)| {
            let norm = dot(vector, vector).sqrt();
            ActiveChunk {
                id: *id,
                vector,
                norm,
            }
        })
        .collect();
    let floor = (1.0 - max_distance) - 1e-3;
    let mut best_pairs: HashMap<(i64, i64), f32> = HashMap::new();
    for i in 0..active.len() {
        let a = &active[i];
        for b in &active[i + 1..] {
            if a.id == b.id {
                continue;
            }
            let denom = a.norm * b.norm;
            let dot = dot(a.vector, b.vector);
            if dot < floor * denom {
                continue;
            }
            let distance = 1.0 - dot / denom;
            if distance.is_nan() || distance > max_distance {
                continue;
            }
            let (lo, hi) = if a.id < b.id {
                (a.id, b.id)
            } else {
                (b.id, a.id)
            };
            let entry = best_pairs.entry((lo, hi)).or_insert(distance);
            if distance < *entry {
                *entry = distance;
            }
        }
    }
    let mut pairs: Vec<DupePair> = Vec::new();
    let mut ranked: Vec<((i64, i64), f32)> = best_pairs.into_iter().collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    for ((lo, hi), distance) in ranked.into_iter().take(limit) {
        let (Some(fact_a), Some(fact_b)) = (rows.get(&lo), rows.get(&hi)) else {
            continue;
        };
        let view = PairView {
            a: fact_a,
            b: fact_b,
        };
        let signals = pair_signals(&view);
        pairs.push(DupePair {
            key_a: fact_a.key.clone(),
            title_a: fact_a.title.clone(),
            key_b: fact_b.key.clone(),
            title_b: fact_b.title.clone(),
            distance,
            class: classify_view_with_signals(&view, &signals),
            shared_identifiers: signals.shared_identifiers,
            title_jaccard: signals.title_jaccard,
            same_mechanism: signals.same_mechanism,
        });
    }
    pairs.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    pairs.truncate(limit);
    let facts_by_key = rows.into_values().map(|f| (f.key.clone(), f)).collect();
    Ok((pairs, facts_by_key))
}

pub fn plan_for(conn: &Connection, max_distance: f32, limit: usize) -> Result<MergePlan> {
    let (pairs, facts) = find_with_facts(conn, max_distance, limit)?;
    plan_from_facts(conn, &pairs, &facts, None)
}

pub fn plan(conn: &Connection, pairs: &[DupePair]) -> Result<MergePlan> {
    let mut keys: Vec<String> = Vec::with_capacity(pairs.len() * 2);
    for pair in pairs {
        keys.push(pair.key_a.clone());
        keys.push(pair.key_b.clone());
    }
    let facts = load_facts_for_keys(conn, &keys)?;
    plan_from_facts(conn, pairs, &facts, None)
}

fn plan_from_facts(
    conn: &Connection,
    pairs: &[DupePair],
    facts: &HashMap<String, RowFacts>,
    caller: Option<&crate::names::Pen>,
) -> Result<MergePlan> {
    let mut out = MergePlan::default();
    let mut writability: HashMap<String, std::result::Result<(), String>> = HashMap::new();

    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut parent: Vec<usize> = Vec::new();
    for pair in pairs {
        let (ka, kb) = if pair.key_a <= pair.key_b {
            (pair.key_a.clone(), pair.key_b.clone())
        } else {
            (pair.key_b.clone(), pair.key_a.clone())
        };
        if pair.class != Class::Duplicate {
            let reason = match pair.class {
                Class::Contradiction => {
                    let view = ordered_view(facts, &ka, &kb)?;
                    contradiction_reason(&view).unwrap_or_else(|| refusal(pair, pair.class).reason)
                }
                _ => refusal(pair, pair.class).reason,
            };
            out.refused.push(Refusal {
                key_a: ka,
                key_b: kb,
                class: pair.class,
                reason,
            });
            continue;
        }
        let view = ordered_view(facts, &pair.key_a, &pair.key_b)?;
        let reason = match judge(&view) {
            Verdict::Merge => None,
            Verdict::Refuse(reason) => Some(reason),
            Verdict::Supersede { reason, .. } => Some(reason),
        };
        if let Some(reason) = reason {
            out.refused.push(Refusal {
                key_a: ka,
                key_b: kb,
                class: Class::Duplicate,
                reason,
            });
            continue;
        }
        if let Some(reason) =
            authority_refusal(conn, caller, [&pair.key_a, &pair.key_b], &mut writability)
        {
            out.refused.push(Refusal {
                key_a: ka,
                key_b: kb,
                class: Class::Duplicate,
                reason,
            });
            continue;
        }
        let a = slot(&mut ids, &mut parent, &pair.key_a);
        let b = slot(&mut ids, &mut parent, &pair.key_b);
        let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
        if ra != rb {
            parent[ra] = rb;
        }
    }

    let mut components: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (key, &id) in &ids {
        let r = root(&mut parent, id);
        components.entry(r).or_default().push(key.clone());
    }
    for mut members in components.into_values() {
        if members.len() < 2 {
            continue;
        }
        members.sort();
        let mut keep = members[0].clone();
        for m in &members[1..] {
            let (next, _, _) = keeper_from_facts(fact(facts, &keep)?, fact(facts, m)?);
            keep = next;
        }
        let cluster = members.len();
        for m in &members {
            if *m == keep {
                continue;
            }
            let (_, _, mut reason) = keeper_from_facts(fact(facts, &keep)?, fact(facts, m)?);
            if cluster > 2 {
                reason.push_str(&format!(" (one keeper for a cluster of {cluster})"));
            }
            out.steps.push(PlanEntry {
                keep: keep.clone(),
                absorb: m.clone(),
                reason,
            });
        }
    }
    out.steps
        .sort_by(|a, b| a.keep.cmp(&b.keep).then_with(|| a.absorb.cmp(&b.absorb)));
    out.refused
        .sort_by(|a, b| a.key_a.cmp(&b.key_a).then_with(|| a.key_b.cmp(&b.key_b)));
    Ok(out)
}

fn slot(ids: &mut HashMap<String, usize>, parent: &mut Vec<usize>, key: &str) -> usize {
    if let Some(&i) = ids.get(key) {
        return i;
    }
    let i = parent.len();
    parent.push(i);
    ids.insert(key.to_string(), i);
    i
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn authority_refusal(
    conn: &Connection,
    caller: Option<&crate::names::Pen>,
    keys: [&String; 2],
    writability: &mut HashMap<String, std::result::Result<(), String>>,
) -> Option<String> {
    let mut failures = Vec::new();
    for key in keys {
        let result = writability.entry(key.clone()).or_insert_with(|| {
            crate::store::may_write(conn, key, caller).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            if e.contains(key.as_str()) {
                failures.push(e.clone());
            } else {
                failures.push(format!("{key}: {e}"));
            }
        }
    }
    if failures.is_empty() {
        return None;
    }
    Some(format!(
        "the caller cannot write both rows of this merge, so it is refused: {}. A merge writes the keeper and deletes the absorbed row; ask a pen that can write both rows to run it.",
        failures.join("; ")
    ))
}

fn refusal(pair: &DupePair, class: Class) -> Refusal {
    let reason = match class {
        Class::Series => "a dated series: each row is the only record of its day, so merging them \
                         destroys the series to save nothing. If the newest supersedes the older, \
                         delete the older and leave a pointer — do not merge."
            .to_string(),
        Class::Artifact => "a verbatim capture: collapsing is safe only into ONE row that CITES the \
                            source (SHA, issue or URL). Cite it first, then merge — and never merge \
                            a capture into a lesson that already carries it."
            .to_string(),
        Class::Contradiction => "a contradiction: same identifier with incompatible claims on a \
                                 named field. Re-run the measurements, then delete the wrong row — \
                                 never merge a contradiction."
            .to_string(),
        Class::Distinct => "close by embedding, different in content: a false positive, not a merge \
                            candidate."
            .to_string(),
        Class::Duplicate => "a duplicate: merged into its component's keeper".to_string(),
    };
    Refusal {
        key_a: pair.key_a.clone(),
        key_b: pair.key_b.clone(),
        class,
        reason,
    }
}

#[cfg(test)]
mod tests;
