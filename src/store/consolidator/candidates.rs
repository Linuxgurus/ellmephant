//! #493 — long-term candidates for a short-term group + `same_entity` two-signal annotation.
//!
//! Candidate sources: exact subject join (`memory.subject_id`), per-fact semantic KNN over the
//! memory index (top-4 per queue fact, max_distance 0.52), and `affects` hints. Tag overlap is a
//! hint/rerank (metadata only, never identity). No subject-embedding KNN and no subject_key string
//! KNN in v1 (the replay gate showed neither adds recall).

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::embed::Embedder;
use crate::error::Result;
use crate::index::vec;
use crate::store::clock;

use super::Item;

pub const PER_FACT_TOP: usize = 4;
pub const CANDIDATE_MAX_DISTANCE: f32 = 0.52;
pub const CANDIDATE_CAP: usize = 10;
pub const ANCHOR_RESERVED_SLOTS: usize = 4;
pub const DF_FLOOR: usize = 25;
pub const DF_FRACTION: f64 = 0.01;
/// Bar chosen by the #488 replay: distinctive_tokens(df relative) >= 1.
pub const ANCHOR_BAR: f64 = 1.0;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CandidateCounts {
    pub union_candidates: usize,
    pub candidates: usize,
    pub same_entity_true: usize,
    pub same_entity_false: usize,
    pub tag_overlap: usize,
    pub anchor_pass: usize,
    /// Computable per-group signal: candidates exist but none is same_entity (so a create would
    /// happen while a candidate existed).
    pub would_create_while_candidate_existed: bool,
}

#[derive(Debug, Clone)]
struct RawMemory {
    id: i64,
    key: String,
    title: String,
    tags: Vec<String>,
    subject_id: Option<i64>,
    keep_until: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct Cand {
    mem_id: i64,
    key: String,
    title: String,
    tags: Vec<String>,
    subject_id: Option<i64>,
    distance: Option<f32>,
    via: BTreeSet<String>,
    semantic: bool,
    tag_overlap: usize,
    anchor: f64,
    anchor_pass: bool,
    same_entity: bool,
}

fn stopword(t: &str) -> bool {
    matches!(
        t,
        "the"
            | "and"
            | "for"
            | "from"
            | "with"
            | "that"
            | "this"
            | "into"
            | "not"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "its"
            | "can"
            | "will"
            | "all"
            | "any"
            | "out"
            | "over"
            | "after"
            | "before"
            | "under"
            | "about"
            | "more"
            | "less"
            | "than"
            | "then"
            | "when"
            | "where"
            | "which"
            | "who"
            | "what"
            | "how"
            | "why"
            | "you"
            | "your"
            | "our"
            | "their"
            | "they"
            | "them"
            | "one"
            | "two"
            | "three"
    )
}

fn tokens(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            cur.extend(ch.to_lowercase());
        } else if !cur.is_empty() {
            if cur.chars().count() >= 3 && !stopword(&cur) {
                out.insert(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.chars().count() >= 3 && !stopword(&cur) {
        out.insert(cur);
    }
    out
}

fn normalise_subject_key(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn df_map(rows: &[RawMemory]) -> HashMap<String, usize> {
    let mut df: HashMap<String, usize> = HashMap::new();
    for m in rows {
        let mut tok = tokens(&m.key);
        tok.extend(tokens(&m.title));
        for t in tok {
            *df.entry(t).or_insert(0) += 1;
        }
    }
    df
}

fn anchor_score(
    subject_tokens: &BTreeSet<String>,
    m: &RawMemory,
    df: &HashMap<String, usize>,
    cutoff: usize,
) -> f64 {
    let mut mem_tok = tokens(&m.key);
    mem_tok.extend(tokens(&m.title));
    subject_tokens
        .iter()
        .filter(|t| mem_tok.contains(*t) && df.get(*t).copied().unwrap_or(0) <= cutoff)
        .count() as f64
}

fn parse_tags(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn query(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    items: &[Item],
) -> Result<(Vec<Cand>, CandidateCounts, Option<String>)> {
    let now = clock::now(conn)?;
    let mut stmt = conn
        .prepare("SELECT id, key, title, tags, subject_id, keep_until FROM memory ORDER BY id")?;
    let all_rows: Vec<RawMemory> = stmt
        .query_map([], |r| {
            let tags_raw: String = r.get(3)?;
            Ok(RawMemory {
                id: r.get(0)?,
                key: r.get(1)?,
                title: r.get(2)?,
                tags: parse_tags(&tags_raw),
                subject_id: r.get(4)?,
                keep_until: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let live: Vec<RawMemory> = all_rows
        .iter()
        .filter(|m| clock::live(m.keep_until.as_deref(), &now))
        .cloned()
        .collect();
    let live_by_id: HashMap<i64, usize> = live.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let live_by_key: HashMap<&str, usize> = live
        .iter()
        .enumerate()
        .map(|(i, m)| (m.key.as_str(), i))
        .collect();

    let group_subject_id = items.iter().find_map(|i| i.subject_id);
    let subject_key_raw = items
        .first()
        .map(|i| normalise_subject_key(&i.subject_key))
        .unwrap_or_default();
    let subject_tokens = tokens(&subject_key_raw);
    let group_tags: HashSet<String> = items.iter().flat_map(|i| i.tags.iter().cloned()).collect();

    let df = df_map(&all_rows);
    let cutoff = ((all_rows.len() as f64) * DF_FRACTION).ceil() as usize;
    let cutoff = cutoff.max(DF_FLOOR);

    let mut by_id: HashMap<i64, Cand> = HashMap::new();
    let mut add = |idx: usize, via: &str, dist: Option<f32>, semantic: bool| {
        let m = &live[idx];
        let e = by_id.entry(m.id).or_insert_with(|| Cand {
            mem_id: m.id,
            key: m.key.clone(),
            title: m.title.clone(),
            tags: m.tags.clone(),
            subject_id: m.subject_id,
            distance: None,
            via: BTreeSet::new(),
            semantic: false,
            tag_overlap: 0,
            anchor: 0.0,
            anchor_pass: false,
            same_entity: false,
        });
        e.via.insert(via.to_string());
        if semantic {
            e.semantic = true;
            if let Some(d) = dist {
                e.distance = Some(match e.distance {
                    Some(old) => old.min(d),
                    None => d,
                });
            }
        }
    };

    // Exact subject join (primary).
    if let Some(sid) = group_subject_id {
        for (idx, m) in live.iter().enumerate() {
            if m.subject_id == Some(sid) {
                add(idx, "subject", None, false);
            }
        }
    }

    // Per-fact semantic KNN: each queue row is one fact (legacy rows may carry several facts in
    // one vector, but the vector is per row).
    let mut semantic_reasons: Vec<String> = Vec::new();
    for item in items {
        let stored: Option<Vec<u8>> = conn
            .query_row(
                "SELECT embedding FROM short_term_vec WHERE vector_id = ?1",
                params![item.id],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .ok();
        let vector: Option<Vec<f32>> = match stored {
            Some(blob) => Some(vec::from_blob(&blob)),
            None => match embedder {
                Some(e) => match e.embed_query(&item.information) {
                    Ok(v) => Some(v),
                    Err(err) => {
                        semantic_reasons.push(format!("embed query failed: {err}"));
                        None
                    }
                },
                None => {
                    semantic_reasons
                        .push("no stored vector and no embedder for a queue fact".to_string());
                    None
                }
            },
        };
        let Some(vector) = vector else {
            continue;
        };
        match vec::knn(
            conn,
            &vector,
            &vec::Knn {
                k: PER_FACT_TOP,
                max_distance: Some(CANDIDATE_MAX_DISTANCE),
            },
            Some("memory"),
        ) {
            Ok(hits) => {
                for (mem_id, dist) in hits {
                    if let Some(&idx) = live_by_id.get(&mem_id) {
                        add(idx, "semantic", Some(dist), true);
                    }
                }
            }
            Err(err) => semantic_reasons.push(format!("semantic KNN failed: {err}")),
        }
    }
    semantic_reasons.sort();
    semantic_reasons.dedup();
    let semantic_error = (!semantic_reasons.is_empty())
        .then(|| format!("semantic leg unavailable: {}", semantic_reasons.join("; ")));
    // Affects hints by key.
    for item in items {
        for key in &item.affects {
            if let Some(&idx) = live_by_key.get(key.as_str()) {
                add(idx, "affects", None, false);
            }
        }
    }

    let mut union: Vec<Cand> = by_id.into_values().collect();
    for c in &mut union {
        c.tag_overlap = c.tags.iter().filter(|t| group_tags.contains(*t)).count();
        if let Some(&idx) = live_by_id.get(&c.mem_id) {
            let m = &live[idx];
            c.anchor = anchor_score(&subject_tokens, m, &df, cutoff);
            c.anchor_pass = c.anchor >= ANCHOR_BAR;
        }
    }

    // Base rank: exact subject join, affects, semantic distance, tag overlap, anchor score, key.
    let has = |c: &Cand, v: &str| c.via.contains(v);
    let base_cmp = |a: &Cand, b: &Cand| {
        has(b, "subject")
            .cmp(&has(a, "subject"))
            .then_with(|| has(b, "affects").cmp(&has(a, "affects")))
            .then_with(|| {
                a.distance
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&b.distance.unwrap_or(f32::INFINITY))
            })
            .then_with(|| b.tag_overlap.cmp(&a.tag_overlap))
            .then_with(|| b.anchor.total_cmp(&a.anchor))
            .then_with(|| a.key.cmp(&b.key))
    };

    // Reservation: anchor-passing candidates are shown first (up to a few slots) so a
    // distance-first sort never cuts the row the consolidator would link to.
    union.sort_by(base_cmp);
    let mut chosen: Vec<Cand> = Vec::new();
    let mut chosen_keys: HashSet<String> = HashSet::new();
    let mut anchored: Vec<Cand> = union.iter().filter(|c| c.anchor_pass).cloned().collect();
    anchored.sort_by(|a, b| b.anchor.total_cmp(&a.anchor).then_with(|| base_cmp(a, b)));
    for c in anchored.into_iter() {
        if chosen.len() >= ANCHOR_RESERVED_SLOTS.min(CANDIDATE_CAP) {
            break;
        }
        chosen_keys.insert(c.key.clone());
        chosen.push(c);
    }
    for c in union.iter() {
        if chosen.len() >= CANDIDATE_CAP {
            break;
        }
        if chosen_keys.insert(c.key.clone()) {
            chosen.push(c.clone());
        }
    }

    // same_entity: true on subject_id equality; for legacy null rows only with BOTH anchor pass
    // AND semantic support, and only the top 1-2 by anchor score.
    let mut eligible_legacy: Vec<usize> = chosen
        .iter()
        .enumerate()
        .filter(|(_, c)| c.subject_id.is_none() && c.anchor_pass && c.semantic)
        .map(|(i, _)| i)
        .collect();
    eligible_legacy.sort_by(|&a, &b| {
        chosen[b]
            .anchor
            .total_cmp(&chosen[a].anchor)
            .then_with(|| {
                chosen[a]
                    .distance
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&chosen[b].distance.unwrap_or(f32::INFINITY))
            })
            .then_with(|| chosen[a].key.cmp(&chosen[b].key))
    });
    let legacy_top: HashSet<usize> = eligible_legacy.into_iter().take(2).collect();
    for (i, c) in chosen.iter_mut().enumerate() {
        let exact = group_subject_id.is_some() && c.subject_id == group_subject_id;
        c.same_entity = exact || (legacy_top.contains(&i) && c.subject_id.is_none());
    }

    chosen.sort_by(|a, b| {
        b.same_entity
            .cmp(&a.same_entity)
            .then_with(|| base_cmp(a, b))
    });

    let counts = CandidateCounts {
        union_candidates: union.len(),
        candidates: chosen.len(),
        same_entity_true: chosen.iter().filter(|c| c.same_entity).count(),
        same_entity_false: chosen.iter().filter(|c| !c.same_entity).count(),
        tag_overlap: chosen.iter().filter(|c| c.tag_overlap > 0).count(),
        anchor_pass: chosen.iter().filter(|c| c.anchor_pass).count(),
        would_create_while_candidate_existed: !chosen.is_empty()
            && !chosen.iter().any(|c| c.same_entity),
    };
    Ok((chosen, counts, semantic_error))
}

pub(super) fn to_neighbour(conn: &Connection, c: &Cand) -> Result<super::Neighbour> {
    let memory = crate::store::get(conn, &c.key)?;
    let (snippet, chars) = match memory {
        Some(m) => (
            crate::search::snippet(&m.body, crate::search::SNIPPET_CHARS),
            m.body.chars().count(),
        ),
        None => (String::new(), 0),
    };
    Ok(super::Neighbour {
        key: c.key.clone(),
        title: c.title.clone(),
        tags: c.tags.clone(),
        chars,
        snippet,
        via: c.via.iter().cloned().collect::<Vec<_>>().join("+"),
        distance: c.distance,
        score: None,
        same_entity: c.same_entity,
        tag_overlap: c.tag_overlap,
        anchor_score: Some(c.anchor),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_and_anchor_use_relative_df_cutoff() {
        let rows = vec![
            RawMemory {
                id: 1,
                key: "jane-doe-face".into(),
                title: "Jane Doe face".into(),
                tags: vec![],
                subject_id: None,
                keep_until: None,
            },
            RawMemory {
                id: 2,
                key: "jane-doe-health".into(),
                title: "Jane Doe health".into(),
                tags: vec![],
                subject_id: None,
                keep_until: None,
            },
            RawMemory {
                id: 3,
                key: "unrelated".into(),
                title: "nothing".into(),
                tags: vec![],
                subject_id: None,
                keep_until: None,
            },
        ];
        let df = df_map(&rows);
        let toks = tokens(&normalise_subject_key("Jane/Doe"));
        let cutoff = 25usize.max((rows.len() as f64 * DF_FRACTION).ceil() as usize);
        assert_eq!(cutoff, 25);
        assert_eq!(anchor_score(&toks, &rows[0], &df, cutoff), 2.0);
        assert_eq!(anchor_score(&toks, &rows[2], &df, cutoff), 0.0);
        assert_eq!(normalise_subject_key("  Jane / Doe "), "jane-doe");
    }
}
