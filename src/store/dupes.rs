use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::index::vec::{self, Knn};

mod facts;
mod signals;
use self::facts::*;
use self::signals::pair_signals;

pub const DEFAULT_MAX_DISTANCE: f32 = 0.05;

const NEIGHBOURS: usize = 3;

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
    Paraphrase,
    Distinct,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Duplicate => "duplicate",
            Class::Series => "series",
            Class::Artifact => "artifact",
            Class::Paraphrase => "paraphrase",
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

pub fn find(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
    max_distance: f32,
    limit: usize,
) -> Result<Vec<DupePair>> {
    Ok(find_with_facts(conn, reader, max_distance, limit)?.0)
}

fn find_with_facts(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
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
    let k = (NEIGHBOURS + 1).min(rows.len());

    let mut seen: HashSet<(i64, i64)> = HashSet::new();
    let mut pairs: Vec<DupePair> = Vec::new();
    for &id in rows.keys() {
        let Some(vector) = vec::get(conn, id)? else {
            continue;
        };
        for (other, distance) in vec::knn(
            conn,
            &vector,
            &Knn {
                k,
                max_distance: None,
            },
            Some("memory"),
        )? {
            if other == id || distance > max_distance {
                continue;
            }
            let (lo, hi) = if id < other { (id, other) } else { (other, id) };
            if !seen.insert((lo, hi)) {
                continue;
            }
            let (Some(fact_a), Some(fact_b)) = (rows.get(&lo), rows.get(&hi)) else {
                continue;
            };
            if !reader.sees(&fact_a.audience) || !reader.sees(&fact_b.audience) {
                continue;
            }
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
    }
    pairs.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    pairs.truncate(limit);
    let facts_by_key = rows.into_values().map(|f| (f.key.clone(), f)).collect();
    Ok((pairs, facts_by_key))
}

pub fn plan_for(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
    max_distance: f32,
    limit: usize,
) -> Result<MergePlan> {
    let (pairs, facts) = find_with_facts(conn, reader, max_distance, limit)?;
    plan_from_facts(&pairs, &facts)
}

pub fn plan(conn: &Connection, pairs: &[DupePair]) -> Result<MergePlan> {
    let mut keys: Vec<String> = Vec::with_capacity(pairs.len() * 2);
    for pair in pairs {
        keys.push(pair.key_a.clone());
        keys.push(pair.key_b.clone());
    }
    let facts = load_facts_for_keys(conn, &keys)?;
    plan_from_facts(pairs, &facts)
}

fn plan_from_facts(pairs: &[DupePair], facts: &HashMap<String, RowFacts>) -> Result<MergePlan> {
    let mut out = MergePlan::default();

    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut parent: Vec<usize> = Vec::new();
    for pair in pairs {
        if pair.class != Class::Duplicate {
            out.refused.push(refusal(pair, pair.class));
            continue;
        }
        let view = ordered_view(facts, &pair.key_a, &pair.key_b)?;
        let reason = match judge(&view) {
            Verdict::Merge => None,
            Verdict::Refuse(reason) => Some(reason),
            Verdict::Supersede { reason, .. } => Some(reason),
        };
        if let Some(reason) = reason {
            let (ka, kb) = if pair.key_a <= pair.key_b {
                (pair.key_a.clone(), pair.key_b.clone())
            } else {
                (pair.key_b.clone(), pair.key_a.clone())
            };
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
        Class::Paraphrase => "a paraphrase: same mechanism restated in different words. Read both \
                              and fold them by hand; never merge automatically."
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
