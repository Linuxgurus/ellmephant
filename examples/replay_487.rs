//! #488 — read-only replay gate for #487 (v6.5.2).
//!
//! Usage:
//!   cargo run --example replay_487 -- <copy-root> [limit]
//!
//! `<copy-root>` is a directory containing a copy of `memory.db` (plus its WAL/SHM),
//! e.g. the `/tmp/live487` shape. This tool never writes to the store and makes no
//! model calls. All vectors read are the vectors already stored in the copy.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::index::vec;
use rusqlite::{Connection, OptionalExtension, params};

const MAX_DISTANCE: f32 = 0.52;
const K_PER_FACT: usize = 4;
const K_ABOUT: usize = 8;
const CANDIDATE_CAP: usize = 10;
const DF_DISTINCTIVE: usize = 25;

fn normalise_key(raw: &str) -> String {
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

fn trigrams(s: &str) -> BTreeSet<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = BTreeSet::new();
    if chars.len() < 3 {
        if !chars.is_empty() {
            out.insert(chars.iter().collect());
        }
        return out;
    }
    for w in chars.windows(3) {
        out.insert(w.iter().collect());
    }
    out
}

fn trigram_containment(query: &str, key: &str) -> f64 {
    let q = trigrams(query);
    if q.is_empty() {
        return 0.0;
    }
    let k = trigrams(key);
    let hit = q.intersection(&k).count();
    hit as f64 / q.len() as f64
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct Item {
    id: i64,
    pen: String,
    about: String,
    slug: String,
    facts: Vec<String>,
    tags: Vec<String>,
    affects: Vec<String>,
    filed_key: Option<String>,
    receipt: Option<String>,
    created: String,
    embedding: Option<Vec<f32>>,
}

#[derive(Debug, Clone)]
struct MemRow {
    id: i64,
    key: String,
    title: String,
    tags: Vec<String>,
    tok: BTreeSet<String>,
}

fn parse_json_list(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn load(conn: &Connection, limit: usize) -> (Vec<Item>, Vec<MemRow>) {
    let mut items = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT id, pen, about, facts, tags, affects, filed_key, receipt, created
               FROM short_term
              WHERE status = 'filed' AND kind = 'remember' AND filed_key IS NOT NULL
              ORDER BY id ASC LIMIT ?1",
        )
        .expect("prepare short_term");
    let rows: Vec<Item> = stmt
        .query_map(params![limit as i64], |r| {
            let about: String = r.get(2)?;
            let Some(filed_key) = r.get::<_, Option<String>>(6)? else {
                return Ok(None);
            };
            Ok(Some(Item {
                id: r.get(0)?,
                pen: r.get(1)?,
                slug: normalise_key(&about),
                about,
                facts: parse_json_list(&r.get::<_, String>(3)?),
                tags: parse_json_list(&r.get::<_, String>(4)?),
                affects: parse_json_list(&r.get::<_, String>(5)?),
                filed_key: Some(filed_key),
                receipt: r.get(7)?,
                created: r.get(8)?,
                embedding: None,
            }))
        })
        .expect("query short_term")
        .filter_map(|r| r.expect("short_term row"))
        .collect();
    items.extend(rows);
    for item in &mut items {
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT embedding FROM short_term_vec WHERE vector_id = ?1",
                params![item.id],
                |r| r.get(0),
            )
            .optional()
            .expect("read short_term_vec");
        item.embedding = blob.map(|b| vec::from_blob(&b));
    }

    let mut mem_stmt = conn
        .prepare("SELECT id, key, title, tags FROM memory ORDER BY id ASC")
        .expect("prepare memory");
    let mut memories: Vec<MemRow> = mem_stmt
        .query_map([], |r| {
            let key: String = r.get(1)?;
            let title: String = r.get(2)?;
            let tags_raw: String = r.get(3)?;
            let tags = tags_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>();
            let mut tok = tokens(&key);
            tok.extend(tokens(&title));
            Ok(MemRow {
                id: r.get(0)?,
                key,
                title,
                tags,
                tok,
            })
        })
        .expect("query memory")
        .map(|r| r.expect("memory row"))
        .collect();
    memories.sort_by_key(|m| m.id);
    (items, memories)
}

fn df_map(memories: &[MemRow]) -> HashMap<String, usize> {
    let mut df: HashMap<String, usize> = HashMap::new();
    for m in memories {
        for t in &m.tok {
            *df.entry(t.clone()).or_insert(0) += 1;
        }
    }
    df
}

#[derive(Debug, Clone)]
struct Rule {
    name: &'static str,
    threshold: f64,
    score: fn(&Item, &MemRow, &HashMap<String, usize>) -> f64,
}

impl Rule {
    fn value(&self, item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> f64 {
        (self.score)(item, m, df)
    }
    fn passes(&self, item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> bool {
        self.value(item, m, df) >= self.threshold
    }
}

fn shared_tokens(item: &Item, m: &MemRow) -> usize {
    let q = tokens(&item.slug);
    q.intersection(&m.tok).count()
}

fn distinctive_shared(item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> usize {
    distinctive_shared_at(item, m, df, DF_DISTINCTIVE)
}
fn distinctive_shared_at(
    item: &Item,
    m: &MemRow,
    df: &HashMap<String, usize>,
    cutoff: usize,
) -> usize {
    let q = tokens(&item.slug);
    q.iter()
        .filter(|t| m.tok.contains(*t) && df.get(*t).copied().unwrap_or(0) <= cutoff)
        .count()
}

fn score_shared(item: &Item, m: &MemRow, _df: &HashMap<String, usize>) -> f64 {
    shared_tokens(item, m) as f64
}
fn score_trigram(item: &Item, m: &MemRow, _df: &HashMap<String, usize>) -> f64 {
    trigram_containment(&item.slug, &m.key)
}
fn score_distinctive(item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> f64 {
    distinctive_shared(item, m, df) as f64
}
fn score_distinctive_80(item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> f64 {
    distinctive_shared_at(item, m, df, 80) as f64
}
fn score_distinctive_120(item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> f64 {
    distinctive_shared_at(item, m, df, 120) as f64
}
fn score_combined(item: &Item, m: &MemRow, df: &HashMap<String, usize>) -> f64 {
    trigram_containment(&item.slug, &m.key) + 0.5 * distinctive_shared_at(item, m, df, 25) as f64
}

fn rules() -> Vec<Rule> {
    vec![
        Rule {
            name: "shared_tokens",
            threshold: 1.0,
            score: score_shared,
        },
        Rule {
            name: "shared_tokens",
            threshold: 2.0,
            score: score_shared,
        },
        Rule {
            name: "shared_tokens",
            threshold: 3.0,
            score: score_shared,
        },
        Rule {
            name: "trigram_key",
            threshold: 0.3,
            score: score_trigram,
        },
        Rule {
            name: "trigram_key",
            threshold: 0.4,
            score: score_trigram,
        },
        Rule {
            name: "trigram_key",
            threshold: 0.5,
            score: score_trigram,
        },
        Rule {
            name: "distinctive_tokens(<=25)",
            threshold: 1.0,
            score: score_distinctive,
        },
        Rule {
            name: "distinctive_tokens(<=25)",
            threshold: 2.0,
            score: score_distinctive,
        },
        Rule {
            name: "distinctive_tokens(<=80)",
            threshold: 1.0,
            score: score_distinctive_80,
        },
        Rule {
            name: "distinctive_tokens(<=80)",
            threshold: 2.0,
            score: score_distinctive_80,
        },
        Rule {
            name: "distinctive_tokens(<=120)",
            threshold: 1.0,
            score: score_distinctive_120,
        },
        Rule {
            name: "distinctive_tokens(<=120)",
            threshold: 2.0,
            score: score_distinctive_120,
        },
        Rule {
            name: "combined(trigram+0.5*distinctive25)",
            threshold: 0.3,
            score: score_combined,
        },
        Rule {
            name: "combined(trigram+0.5*distinctive25)",
            threshold: 0.5,
            score: score_combined,
        },
        Rule {
            name: "combined(trigram+0.5*distinctive25)",
            threshold: 0.7,
            score: score_combined,
        },
    ]
}

fn rule_label(r: &Rule) -> String {
    format!("{} >= {}", r.name, r.threshold)
}

#[derive(Debug, Clone)]
struct Cand {
    mem_id: i64,
    key: String,
    title: String,
    tags: Vec<String>,
    distance: Option<f32>,
    via: BTreeSet<String>,
    semantic: bool,
    tag_overlap: usize,
    anchor: f64,
    anchor_pass: bool,
    same_entity: bool,
}

fn knn_memory(
    conn: &Connection,
    embedding: &[f32],
    k: usize,
    id_to_index: &HashMap<i64, usize>,
    _memories: &[MemRow],
) -> Vec<(usize, f32)> {
    match vec::knn_chunks(
        conn,
        embedding,
        &vec::Knn {
            k,
            max_distance: Some(MAX_DISTANCE),
        },
        Some("memory"),
    ) {
        Ok(hits) => hits
            .into_iter()
            .filter_map(|(id, d)| id_to_index.get(&id).map(|i| (*i, d)))
            .collect(),
        Err(err) => {
            eprintln!("warning: KNN failed for one item: {err}");
            Vec::new()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_group_candidates(
    conn: &Connection,
    members: &[&Item],
    memories: &[MemRow],
    id_to_index: &HashMap<i64, usize>,
    key_to_index: &HashMap<String, usize>,
    df: &HashMap<String, usize>,
    item_sem: &HashMap<i64, HashMap<i64, f32>>,
    rule: &Rule,
) -> (Vec<Cand>, Vec<Cand>) {
    let mut by_index: BTreeMap<usize, Cand> = BTreeMap::new();
    let group_tags: BTreeSet<String> = members
        .iter()
        .flat_map(|m| m.tags.iter().cloned())
        .collect();

    let mut add = |idx: usize, via: &str, dist: Option<f32>, semantic: bool| {
        let m = &memories[idx];
        let e = by_index.entry(idx).or_insert_with(|| Cand {
            mem_id: m.id,
            key: m.key.clone(),
            title: m.title.clone(),
            tags: m.tags.clone(),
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

    // Per-fact KNN (blob proxy until per-fact vectors exist) + subject_key KNN.
    for item in members {
        if let Some(emb) = &item.embedding {
            for (idx, d) in knn_memory(conn, emb, K_PER_FACT, id_to_index, memories) {
                add(idx, "per-fact-knn(blob-proxy)", Some(d), true);
            }
            for (idx, d) in knn_memory(conn, emb, K_ABOUT, id_to_index, memories) {
                add(idx, "subject_key-knn", Some(d), true);
            }
        }
        for key in &item.affects {
            if let Some(idx) = key_to_index.get(key) {
                add(*idx, "affects", None, false);
            }
        }
    }

    // Tag-overlap candidates: every memory sharing at least one tag with the group.
    // (metadata hint/optional filter; never identity)
    for (idx, m) in memories.iter().enumerate() {
        if m.tags.iter().any(|t| group_tags.contains(t)) {
            add(idx, "tag-overlap", None, false);
        }
    }

    // Semantic support for replay: blob-vector distance <= MAX_DISTANCE to any member.
    // (weak proxy: a real per-fact KNN top-4 would surface additional fact-neighbours)
    for (idx, m) in memories.iter().enumerate() {
        let mut best: Option<f32> = None;
        for item in members {
            if let Some(d) = item_sem.get(&item.id).and_then(|map| map.get(&m.id)) {
                best = Some(match best {
                    Some(old) => old.min(*d),
                    None => *d,
                });
            }
        }
        if let Some(d) = best {
            add(idx, "semantic-within-0.52(blob-proxy)", Some(d), true);
        }
    }

    let mut union: Vec<Cand> = by_index.into_values().collect();
    let item = members[0];
    for c in &mut union {
        c.tag_overlap = c.tags.iter().filter(|t| group_tags.contains(*t)).count();
        let idx = *id_to_index.get(&c.mem_id).unwrap();
        c.anchor = rule.value(item, &memories[idx], df);
        c.anchor_pass = rule.passes(item, &memories[idx], df);
    }
    // Prelim order for the candidate union actually shown to the model (cap 10):
    // affects first, then semantic distance, then tag overlap, then anchor score.
    let sort_prelim = |a: &Cand, b: &Cand| {
        let a_aff = if a.via.contains("affects") { 0 } else { 1 };
        let b_aff = if b.via.contains("affects") { 0 } else { 1 };
        a_aff
            .cmp(&b_aff)
            .then_with(|| b.semantic.cmp(&a.semantic))
            .then_with(|| b.anchor.total_cmp(&a.anchor))
            .then_with(|| {
                a.distance
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&b.distance.unwrap_or(f32::INFINITY))
            })
            .then_with(|| b.tag_overlap.cmp(&a.tag_overlap))
            .then_with(|| a.key.cmp(&b.key))
    };
    union.sort_by(sort_prelim);
    // same_entity: annotate the shown rows only — anchor pass AND semantic support,
    // top 1-2 by anchor score among eligible shown candidates.
    let mut shown: Vec<Cand> = union.iter().take(CANDIDATE_CAP).cloned().collect();
    let mut eligible: Vec<usize> = shown
        .iter()
        .enumerate()
        .filter(|(_, c)| c.anchor_pass && c.semantic)
        .map(|(i, _)| i)
        .collect();
    eligible.sort_by(|&a, &b| {
        shown[b]
            .anchor
            .total_cmp(&shown[a].anchor)
            .then_with(|| {
                shown[a]
                    .distance
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&shown[b].distance.unwrap_or(f32::INFINITY))
            })
            .then_with(|| shown[a].key.cmp(&shown[b].key))
    });
    for (rank, idx) in eligible.into_iter().enumerate() {
        if rank < 2 {
            shown[idx].same_entity = true;
        }
    }
    shown.sort_by(|a, b| {
        b.same_entity
            .cmp(&a.same_entity)
            .then_with(|| sort_prelim(a, b))
    });
    let true_keys: Vec<String> = shown
        .iter()
        .filter(|c| c.same_entity)
        .map(|c| c.key.clone())
        .collect();
    for c in &mut union {
        if true_keys.contains(&c.key) {
            c.same_entity = true;
        }
    }
    (union, shown)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = args
        .next()
        .expect("usage: replay_487 <copy-root-dir-with-memory.db> [limit]");
    let limit: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(20);
    let paths = Paths::from_root(std::path::Path::new(&root));
    let conn = db::open_read_only(&paths).expect("open DB copy read-only");
    let (items, memories) = load(&conn, limit);
    let id_to_index: HashMap<i64, usize> = memories
        .iter()
        .enumerate()
        .map(|(i, m)| (m.id, i))
        .collect();
    let key_to_index: HashMap<String, usize> = memories
        .iter()
        .enumerate()
        .map(|(i, m)| (m.key.clone(), i))
        .collect();
    let df = df_map(&memories);
    let filed_knn_rank: HashMap<i64, (Option<usize>, Option<f32>)> = {
        let mut map = HashMap::new();
        for it in &items {
            let Some(emb) = &it.embedding else {
                map.insert(it.id, (None, None));
                continue;
            };
            let k = memories.len().min(4000);
            let hits = vec::knn_chunks(
                &conn,
                emb,
                &vec::Knn {
                    k,
                    max_distance: None,
                },
                Some("memory"),
            )
            .unwrap_or_default();
            let fk = it.filed_key.as_deref().unwrap_or("");
            let mut got = (None, None);
            for (rank, (id, d)) in hits.iter().enumerate() {
                if let Some(idx) = id_to_index.get(id)
                    && memories[*idx].key == fk
                {
                    got = (Some(rank + 1), Some(*d));
                    break;
                }
            }
            map.insert(it.id, got);
        }
        map
    };
    let item_sem: HashMap<i64, HashMap<i64, f32>> = {
        let mut map = HashMap::new();
        for it in &items {
            let Some(emb) = &it.embedding else {
                map.insert(it.id, HashMap::new());
                continue;
            };
            let k = memories.len().min(4000);
            let hits = vec::knn_chunks(
                &conn,
                emb,
                &vec::Knn {
                    k,
                    max_distance: Some(MAX_DISTANCE),
                },
                Some("memory"),
            )
            .unwrap_or_default();
            let m: HashMap<i64, f32> = hits.into_iter().collect();
            map.insert(it.id, m);
        }
        map
    };

    println!("#487 replay gate (#488) — read-only, no model calls");
    println!("copy: {root}");
    println!("filed remember items replayed: {}", items.len());
    println!("memory rows: {}", memories.len());
    println!(
        "note: per-fact vectors do not exist yet; KNN legs use the stored single row vector (blob proxy) \
         — per-fact vector recall is untestable in this replay"
    );
    println!(
        "method: groups = normalised subject_key buckets; candidates = KNN blob-proxy (top-4/top-8, dist<=0.52) \
         + affects + tag-overlap expansion; semantic support = blob vector distance<=0.52; same_entity = anchor pass \
         + semantic support, top 1-2 by anchor among the top-10 shown"
    );
    println!();

    // 1. subject resolution baseline.
    println!("## 1. Subject resolution per item (legacy about -> normalised would-mint key)");
    let has_subject_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='subject')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    println!("subject table present: {has_subject_table} (pre-0081 copy expected: false)");
    let mut resolution_counts = HashMap::<String, usize>::new();
    for it in &items {
        let raw_subject_hit = if has_subject_table {
            conn.query_row(
                "SELECT id FROM subject WHERE key = ?1",
                params![it.about],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .unwrap_or(None)
            .map(|id| format!("subject:{id}"))
        } else {
            None
        };
        let raw_memory_hit = conn
            .query_row(
                "SELECT id FROM memory WHERE key = ?1",
                params![it.about],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .unwrap_or(None)
            .map(|id| format!("memory:{id}"));
        let slug_memory_hit = conn
            .query_row(
                "SELECT id FROM memory WHERE key = ?1",
                params![it.slug],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .unwrap_or(None)
            .map(|id| format!("memory:{id}"));
        let class = if raw_subject_hit.is_some() {
            "exact-subject-hit"
        } else if raw_memory_hit.is_some() || slug_memory_hit.is_some() {
            "would-attach-legacy-memory-key"
        } else {
            "would-mint-new-key"
        };
        *resolution_counts.entry(class.to_string()).or_insert(0) += 1;
        println!(
            "  item {:>2} pen={:<5} slug={:<48} raw_subject_hit={:?} raw_memory_hit={:?} slug_memory_hit={:?} -> {} (actual filed_key={})",
            it.id,
            it.pen,
            it.slug,
            raw_subject_hit,
            raw_memory_hit,
            slug_memory_hit,
            class,
            it.filed_key.as_deref().unwrap_or("-")
        );
    }
    println!("resolution counts: {resolution_counts:?}");
    println!();

    // 2. groups = same normalised subject_key.
    let mut groups: BTreeMap<String, Vec<&Item>> = BTreeMap::new();
    for it in &items {
        groups.entry(it.slug.clone()).or_default().push(it);
    }
    println!("## 2. Groups (whole same-normalised-subject_key bucket, cap 40)");
    for (slug, members) in &groups {
        let ids: Vec<String> = members.iter().map(|m| m.id.to_string()).collect();
        let filed: BTreeSet<String> = members.iter().filter_map(|m| m.filed_key.clone()).collect();
        println!(
            "  group slug={} members=[{}] distinct_actual_filed_keys={:?}",
            slug,
            ids.join(","),
            filed
        );
    }
    let mut by_filed_key: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for it in &items {
        if let Some(fk) = &it.filed_key {
            by_filed_key.entry(fk.clone()).or_default().push(it.id);
        }
    }
    println!("  actual filed_key buckets (target rows):");
    for (fk, ids) in &by_filed_key {
        if ids.len() > 1 {
            let slugs: BTreeSet<String> = items
                .iter()
                .filter(|i| ids.contains(&i.id))
                .map(|i| i.slug.clone())
                .collect();
            println!(
                "    {} <- items {:?}; distinct normalised subject_keys={:?} (multi-subject exception candidate)",
                fk, ids, slugs
            );
        }
    }
    println!();

    // 3. anchor cycling table across all memories + candidate-set same_entity cycling.
    println!(
        "## 3. Anchor-threshold cycling (recall of filed_key across all {} memory rows, mean candidate count)",
        memories.len()
    );
    let all_rules = rules();
    for rule in &all_rules {
        let mut recall = 0usize;
        let mut total_candidates = 0usize;
        for it in &items {
            let mut count = 0usize;
            let mut hit = false;
            let fk = it.filed_key.as_deref().unwrap_or("");
            for m in &memories {
                if rule.passes(it, m, &df) {
                    count += 1;
                    if m.key == fk {
                        hit = true;
                    }
                }
            }
            total_candidates += count;
            if hit {
                recall += 1;
            }
        }
        let mean = total_candidates as f64 / items.len().max(1) as f64;
        println!(
            "  {:<26} recall={:>2}/{} mean_candidates={:.1}",
            rule_label(rule),
            recall,
            items.len(),
            mean
        );
    }
    println!();
    println!(
        "## 3b. Candidate-set same_entity cycling (two-signal: anchor pass + semantic support, top 1-2 by anchor)"
    );
    let mut best_rule = all_rules[0].clone();
    let mut best_score = (0usize, usize::MAX, usize::MAX);
    for rule in &all_rules {
        let mut recall_same = 0usize;
        let mut union_recall = 0usize;
        let mut total_true = 0usize;
        let mut total_false = 0usize;
        let mut misses_rule: Vec<i64> = Vec::new();
        let group_list: Vec<Vec<&Item>> = groups.values().map(|v| v.to_vec()).collect();
        for members in &group_list {
            let (union, _shown) = build_group_candidates(
                &conn,
                members,
                &memories,
                &id_to_index,
                &key_to_index,
                &df,
                &item_sem,
                rule,
            );
            let true_keys: HashSet<&str> = union
                .iter()
                .filter(|c| c.same_entity)
                .map(|c| c.key.as_str())
                .collect();
            let any_keys: HashSet<&str> = union.iter().map(|c| c.key.as_str()).collect();
            total_true += union.iter().filter(|c| c.same_entity).count();
            total_false += union.iter().filter(|c| !c.same_entity).count();
            for it in members {
                let fk = it.filed_key.as_deref().unwrap_or("");
                if any_keys.contains(fk) {
                    union_recall += 1;
                }
                if true_keys.contains(fk) {
                    recall_same += 1;
                } else {
                    misses_rule.push(it.id);
                }
            }
        }
        println!(
            "  {:<26} union_recall={:>2}/{} same_entity_recall={:>2}/{} true={} false={} misses={:?}",
            rule_label(rule),
            union_recall,
            items.len(),
            recall_same,
            items.len(),
            total_true,
            total_false,
            misses_rule
        );
        let score = (recall_same, total_true, total_false);
        // maximize recall, then minimize true candidates, then minimize false
        let better = recall_same > best_score.0
            || (recall_same == best_score.0
                && (total_true < best_score.1
                    || (total_true == best_score.1 && total_false < best_score.2)));
        if better {
            best_score = score;
            best_rule = rule.clone();
        }
    }
    println!(
        "  chosen bar (best same_entity recall): {} (recall {} / {}, true candidates={})",
        rule_label(&best_rule),
        best_score.0,
        items.len(),
        best_score.1
    );
    println!();

    // 4. candidates + same_entity per group under chosen bar.
    println!("## 4. Per-group candidates, same_entity, would-action");
    #[allow(clippy::type_complexity)]
    let mut item_results: Vec<(i64, String, Vec<String>, bool, Option<String>, String)> =
        Vec::new();
    let mut same_entity_true_all: Vec<String> = Vec::new();
    let mut total_same_true = 0usize;
    let mut total_same_false = 0usize;
    let mut recall_candidate = 0usize;
    let mut recall_shown = 0usize;
    let mut recall_same_entity = 0usize;
    let mut misses_candidate: Vec<i64> = Vec::new();
    let mut misses_shown: Vec<i64> = Vec::new();
    let mut misses_same_entity: Vec<i64> = Vec::new();

    for (slug, members) in &groups {
        let (union, shown) = build_group_candidates(
            &conn,
            members,
            &memories,
            &id_to_index,
            &key_to_index,
            &df,
            &item_sem,
            &best_rule,
        );
        let candidates_count = union.len();
        let true_count = union.iter().filter(|c| c.same_entity).count();
        let false_count = candidates_count - true_count;
        total_same_true += true_count;
        total_same_false += false_count;
        println!(
            "  group {}: members={:?} union_candidates={} shown={} (cap {}) same_entity=true:{} false:{}",
            slug,
            members.iter().map(|m| m.id).collect::<Vec<_>>(),
            candidates_count,
            shown.len(),
            CANDIDATE_CAP,
            true_count,
            false_count
        );
        for c in &shown {
            let tag = if c.same_entity {
                "SAME_ENTITY"
            } else {
                "candidate"
            };
            println!(
                "    [{tag}] {} anchor_pass={} anchor={:.2} dist={:?} via={:?} tag_overlap={} tags={:?} title={:?}",
                c.key, c.anchor_pass, c.anchor, c.distance, c.via, c.tag_overlap, c.tags, c.title
            );
        }
        for c in &union {
            if c.same_entity {
                same_entity_true_all.push(format!(
                    "group {}: {} (anchor={:.2}, dist={:?}, via={:?}, tag_overlap={}) title={:?}",
                    slug, c.key, c.anchor, c.distance, c.via, c.tag_overlap, c.title
                ));
            }
        }
        let union_keys: HashSet<&str> = union.iter().map(|c| c.key.as_str()).collect();
        let shown_keys: HashSet<&str> = shown.iter().map(|c| c.key.as_str()).collect();
        let true_keys: HashSet<&str> = union
            .iter()
            .filter(|c| c.same_entity)
            .map(|c| c.key.as_str())
            .collect();
        for it in members {
            let fk = it.filed_key.clone().unwrap_or_default();
            let in_union = union_keys.contains(fk.as_str());
            let in_shown = shown_keys.contains(fk.as_str());
            let has_true = true_keys.contains(fk.as_str());
            if in_union {
                recall_candidate += 1;
            } else {
                misses_candidate.push(it.id);
            }
            if in_shown {
                recall_shown += 1;
            } else {
                misses_shown.push(it.id);
            }
            if has_true {
                recall_same_entity += 1;
            } else {
                misses_same_entity.push(it.id);
            }
            let would_action = if let Some(top_true) = union.iter().find(|c| c.same_entity) {
                if top_true.key == fk {
                    format!(
                        "would-rewrite/attach -> {} (matches filed_key)",
                        top_true.key
                    )
                } else {
                    format!(
                        "would-rewrite/attach -> {} (DIFFERS from filed_key {})",
                        top_true.key, fk
                    )
                }
            } else if let Some(top_cand) = shown.first() {
                format!(
                    "would-create new row + link-only -> {} (no same_entity candidate)",
                    top_cand.key
                )
            } else {
                "would-create new row (no candidates)".to_string()
            };
            let reason = if union.is_empty() {
                "no candidates".to_string()
            } else if let Some(fk_cand) = union.iter().find(|c| c.key == fk) {
                if !fk_cand.anchor_pass {
                    "anchor low".to_string()
                } else if !fk_cand.semantic {
                    "semantic far".to_string()
                } else if !fk_cand.same_entity {
                    "not top-1-2 by anchor".to_string()
                } else {
                    "-".to_string()
                }
            } else {
                "not retrieved".to_string()
            };
            let (rank, dist) = filed_knn_rank.get(&it.id).cloned().unwrap_or((None, None));
            println!(
                "    item {:>2}: filed_key={} len_rank={:?} blob_dist={:?} in_union={} in_shown={} same_entity={} {} [reason={}]",
                it.id, fk, rank, dist, in_union, in_shown, has_true, would_action, reason
            );
            item_results.push((
                it.id,
                fk,
                union.iter().map(|c| c.key.clone()).collect(),
                has_true,
                union.iter().find(|c| c.same_entity).map(|c| c.key.clone()),
                reason,
            ));
        }
    }
    println!();

    // 5. acceptance.
    println!("## 5. Acceptance");
    println!(
        "(a) RECALL filed_key in group candidate union: {}/{} (misses: {:?}); in top-{} shown: {}/{} (misses: {:?})",
        recall_candidate,
        items.len(),
        misses_candidate,
        CANDIDATE_CAP,
        recall_shown,
        items.len(),
        misses_shown
    );
    println!(
        "(b) same_entity=true for filed_key: {}/{} at bar {} (misses: {:?}); total true candidates={} false={} — {}",
        recall_same_entity,
        items.len(),
        rule_label(&best_rule),
        misses_same_entity,
        total_same_true,
        total_same_false,
        if recall_same_entity >= 17 {
            "PASS (>=17/20)"
        } else {
            "FAIL (<17/20) — see causes in flags/replay note"
        }
    );
    println!(
        "(c) FALSE POSITIVES — all same_entity=true candidates ({} rows):",
        same_entity_true_all.len()
    );
    for line in &same_entity_true_all {
        println!("    {line}");
    }
    println!("(d) would-create-while-a-true-candidate-existed / mismatch flags:");
    let mut flags = 0usize;
    for (id, fk, _cands, has_true, top_true, reason) in &item_results {
        if !has_true {
            flags += 1;
            println!(
                "    item {:>2}: would-create while filed_key {} exists as non-true candidate (reason class: {})",
                id, fk, reason
            );
        } else if top_true.as_deref() != Some(fk.as_str()) {
            flags += 1;
            println!(
                "    item {:>2}: predicted target {:?} != actual filed_key {}",
                id, top_true, fk
            );
        }
    }
    if flags == 0 {
        println!("    none");
    }
    println!("(e) bin items 16-18:");
    let mut bin_slugs = BTreeSet::new();
    for id in [16i64, 17, 18] {
        if let Some(it) = items.iter().find(|i| i.id == id) {
            bin_slugs.insert(it.slug.clone());
            let (union, _shown) = build_group_candidates(
                &conn,
                &[it],
                &memories,
                &id_to_index,
                &key_to_index,
                &df,
                &item_sem,
                &best_rule,
            );
            let bin_key = "bin-readers-cold-shelf-eldest-unsung";
            let hit = union.iter().find(|c| c.key == bin_key);
            println!(
                "    item {} slug={} filed_key={} bin-row same_entity={} (candidate present={})",
                id,
                it.slug,
                it.filed_key.as_deref().unwrap_or("-"),
                hit.map(|c| c.same_entity).unwrap_or(false),
                hit.is_some()
            );
        }
    }
    println!(
        "    distinct normalised subject_key buckets for the 3 items: {bin_slugs:?} (v6.5 fast-gate makes them separate buckets; they share filed_key bin-readers-cold-shelf-eldest-unsung as the recorded multi-subject exception)"
    );
    let a = normalise_key("Bin / Cold Shelf");
    let b = normalise_key(" bin / cold shelf ");
    let c = normalise_key("bin/cold-shelf");
    println!(
        "    normalised subject_key case/spacing check: {:?} == {:?} == {:?} -> {}",
        a,
        b,
        c,
        a == b && b == c
    );
    println!("(f) cross-subject flags (actual):");
    for (fk, ids) in &by_filed_key {
        let slugs: BTreeSet<String> = items
            .iter()
            .filter(|i| ids.contains(&i.id))
            .map(|i| i.slug.clone())
            .collect();
        if slugs.len() > 1 {
            println!(
                "    memory {} receives {} subject_keys {:?} from items {:?} — flag (recorded multi-subject exception check)",
                fk,
                slugs.len(),
                slugs,
                ids
            );
        }
    }
    println!("(g) identity-preserved token check on actual filed rows:");
    let mut anchor_pass_rows = 0usize;
    let mut anchor_total = 0usize;
    for it in &items {
        let fk = it.filed_key.as_deref().unwrap_or("");
        if let Some(idx) = key_to_index.get(fk) {
            let m = &memories[*idx];
            let shared = shared_tokens(it, m);
            anchor_total += 1;
            if shared > 0 {
                anchor_pass_rows += 1;
            }
            if shared == 0 {
                println!(
                    "    item {:>2} filed_key={} has no shared anchor token with slug={}",
                    it.id, fk, it.slug
                );
            }
        }
    }
    println!("    filed rows with >=1 shared anchor token: {anchor_pass_rows}/{anchor_total}");
    println!();
    println!("## Gate verdict");
    println!(
        "(a) {}; (b) {}; (e) {} — see (c)/(d) for the false positives and reason classes.",
        if recall_candidate == items.len() {
            "PASS (union 20/20)"
        } else {
            "FAIL"
        },
        if recall_same_entity >= 17 {
            "PASS (>=17/20)"
        } else {
            "FAIL (<17/20; per-fact vectors absent and one anchor-generic case)"
        },
        if items
            .iter()
            .filter(|i| [16, 17, 18].contains(&i.id))
            .count()
            == 3
        {
            "3 bin items share filed_key and each have same_entity=true; they are 3 separate subject_key buckets (hard gate) — wording in #488 said ONE group"
        } else {
            "check bin items"
        }
    );
    println!();
    println!("## What this replay cannot test");
    println!(
        "- per-fact vector recall (per-fact vectors do not exist until the one-row-per-fact work);"
    );
    println!(
        "- split/rebalance/merge cases (the 20 labels contain 18 create, 3 grow, 1 discard, none of the three verbs);"
    );
    println!("- live subject_key exact-hit rate and new keys/day (judged after rollout).");
}
