use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::index::vec;
use crate::store::{config, consolidator, record, short_term_vec, slug, subject};

pub const ENABLED_CONFIG_KEY: &str = "subject_match_enabled";
pub const MAX_DISTANCE_CONFIG_KEY: &str = "subject_high_match_max_distance";
pub const MIN_MARGIN_CONFIG_KEY: &str = "subject_high_match_min_margin";
pub const DEFAULT_K: usize = 5;
pub const MAX_K: usize = 50;

pub const BASIS_EMBEDDING_MATCH: &str = "embedding_match";
pub const BASIS_PROVIDED_KEY: &str = "provided_key";
pub const BASIS_PROVIDED_ID: &str = "provided_id";
pub const BASIS_GENERATED: &str = "generated";
pub const BASIS_DISABLED: &str = "disabled";
pub const BASIS_EMBEDDER_UNAVAILABLE: &str = "embedder_unavailable";

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub group_id: Option<String>,
    pub facts: Vec<String>,
    pub subject_key: Option<String>,
    pub subject_id: Option<i64>,
    pub k: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: i64,
    pub key: String,
    pub distance: f32,
    pub memory_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub embedding: Vec<f32>,
    pub candidates: Vec<Candidate>,
    pub high_match: bool,
    pub threshold: f32,
    pub margin: f32,
    pub chosen_key: String,
    pub chosen_id: Option<i64>,
    pub basis: String,
    pub would_create: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    ReadOnly,
    Filing,
}

fn enabled(conn: &Connection) -> Result<bool> {
    let Some(item) = config::get(conn, ENABLED_CONFIG_KEY)? else {
        return Ok(false);
    };
    let value = item.value.trim();
    Ok(value == "true" || value == "1")
}

fn config_f32_required(conn: &Connection, key: &str) -> Result<f32> {
    let Some(item) = config::get(conn, key)? else {
        return Err(Error::Invalid(format!(
            "config `{key}` is required when `{ENABLED_CONFIG_KEY}` is enabled; it has no default"
        )));
    };
    let value = item.value.trim().parse::<f32>().map_err(|_| {
        Error::Invalid(format!(
            "config `{key}` must be a number, got `{}`",
            item.value
        ))
    })?;
    if !value.is_finite() || value < 0.0 {
        return Err(Error::Invalid(format!(
            "config `{key}` must be a finite non-negative number, got `{}`",
            item.value
        )));
    }
    Ok(value)
}

fn thresholds(conn: &Connection, enabled: bool) -> Result<(f32, f32)> {
    if !enabled {
        return Ok((0.0, 0.0));
    }
    Ok((
        config_f32_required(conn, MAX_DISTANCE_CONFIG_KEY)?,
        config_f32_required(conn, MIN_MARGIN_CONFIG_KEY)?,
    ))
}

fn mean_normalized(vectors: &[Vec<f32>]) -> Result<Vec<f32>> {
    let Some(first) = vectors.first() else {
        return Err(Error::Invalid(
            "subject match needs at least one fact or group item".into(),
        ));
    };
    let dim = first.len();
    if dim == 0 {
        return Err(Error::Config("empty fact vector".into()));
    }
    let mut sum = vec![0.0f32; dim];
    for vector in vectors {
        if vector.len() != dim {
            return Err(Error::Config(format!(
                "fact vectors disagree on dimension: {dim} vs {}",
                vector.len()
            )));
        }
        for (acc, value) in sum.iter_mut().zip(vector) {
            *acc += value;
        }
    }
    let mean = 1.0 / vectors.len() as f32;
    for value in &mut sum {
        *value *= mean;
    }
    crate::embed::l2_normalize(&mut sum);
    Ok(sum)
}

type GroupVectors = (Vec<Vec<f32>>, String, Option<String>);

fn group_vectors(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    req: &Request,
) -> Result<Option<GroupVectors>> {
    let group_id = req
        .group_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let facts: Vec<String> = req
        .facts
        .iter()
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .collect();
    match (group_id, facts.is_empty()) {
        (Some(_), false) => Err(Error::Invalid(
            "pass either `group_id` or `facts`, not both".into(),
        )),
        (None, true) => Err(Error::Invalid(
            "subject match needs a `group_id` or one or more `facts`".into(),
        )),
        (Some(group_id), true) => {
            let items = consolidator::group(conn, group_id)?;
            if items.is_empty() {
                return Err(Error::Invalid(format!(
                    "group `{group_id}` has no live short-term items"
                )));
            }
            let provided = items
                .iter()
                .map(|item| item.subject_key.trim())
                .find(|key| !key.is_empty())
                .map(str::to_string);
            let mut vectors = Vec::with_capacity(items.len());
            let mut seed = Vec::new();
            for item in &items {
                let text = if item.information.trim().is_empty() {
                    item.facts.join(" ")
                } else {
                    item.information.clone()
                };
                seed.push(text.clone());
                let vector = match short_term_vec::get(conn, item.id)? {
                    Some(vector) => vector,
                    None => {
                        let Some(embedder) = embedder else {
                            return Ok(None);
                        };
                        embedder.embed_query(&text)?
                    }
                };
                vectors.push(vector);
            }
            Ok(Some((vectors, seed.join(" "), provided)))
        }
        (None, false) => {
            let Some(embedder) = embedder else {
                return Ok(None);
            };
            let mut vectors = Vec::with_capacity(facts.len());
            for fact in &facts {
                vectors.push(embedder.embed_query(fact)?);
            }
            Ok(Some((vectors, facts.join(" "), None)))
        }
    }
}

fn subject_key_of(conn: &Connection, id: i64) -> Result<String> {
    Ok(
        conn.query_row("SELECT key FROM subject WHERE id = ?1", params![id], |r| {
            r.get(0)
        })?,
    )
}

fn require_subject(conn: &Connection, id: i64) -> Result<String> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM subject WHERE id = ?1)",
        params![id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(Error::Invalid(format!("no such subject id: {id}")));
    }
    subject_key_of(conn, id)
}

fn legacy_memory_subject(conn: &Connection, key: &str) -> Result<Option<Option<i64>>> {
    Ok(conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = ?1",
            params![key],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?)
}

fn resolve_provided(conn: &Connection, raw: &str) -> Result<(String, Option<i64>)> {
    let raw = raw.trim();
    if let Some(id) = subject::lookup(conn, raw)? {
        return Ok((subject_key_of(conn, id)?, Some(id)));
    }
    if let Some(subject_id) = legacy_memory_subject(conn, raw)? {
        return match subject_id {
            Some(id) => Ok((subject_key_of(conn, id)?, Some(id))),
            None => Ok((raw.to_string(), None)),
        };
    }
    let normalised = subject::validate_new_key(raw)?;
    if let Some(id) = subject::lookup(conn, &normalised)? {
        return Ok((subject_key_of(conn, id)?, Some(id)));
    }
    if let Some(subject_id) = legacy_memory_subject(conn, &normalised)? {
        return match subject_id {
            Some(id) => Ok((subject_key_of(conn, id)?, Some(id))),
            None => Ok((normalised, None)),
        };
    }
    Ok((normalised, None))
}

fn generated_slug(seed: &str) -> Result<String> {
    let words: Vec<&str> = seed.split_whitespace().take(6).collect();
    let base = slug::slugify(&words.join(" "));
    let trimmed: String = base.chars().take(subject::MAX_SUBJECT_KEY_CHARS).collect();
    let trimmed = trimmed.trim_matches('-');
    let candidate = if trimmed.is_empty() {
        "subject"
    } else {
        trimmed
    };
    subject::validate_new_key(candidate)
}

fn resolve_generated(conn: &Connection, seed: &str) -> Result<(String, Option<i64>, bool)> {
    let slug = generated_slug(seed)?;
    if let Some(id) = subject::lookup(conn, &slug)? {
        return Ok((slug, Some(id), false));
    }
    if let Some(subject_id) = legacy_memory_subject(conn, &slug)? {
        return match subject_id {
            Some(id) => Ok((slug, Some(id), false)),
            None => Ok((slug, None, true)),
        };
    }
    Ok((slug, None, true))
}

fn all_candidates(conn: &Connection, query: &[f32]) -> Result<Vec<Candidate>> {
    if query.is_empty() {
        return Err(Error::Config("empty subject query vector".into()));
    }
    let query_norm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
    if query_norm == 0.0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT s.id, s.key, s.embedding,
                (SELECT COUNT(*) FROM memory m
                  WHERE m.subject_id = s.id
                    AND (m.keep_until IS NULL OR m.keep_until > datetime('now')))
           FROM subject s
          WHERE s.embedding IS NOT NULL
          ORDER BY s.key",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Vec<u8>>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, key, blob, memory_count) = row?;
        if memory_count <= 0 {
            continue;
        }
        let embedding = vec::from_blob(&blob);
        if embedding.len() != query.len() {
            continue;
        }
        let norm = embedding.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm == 0.0 {
            continue;
        }
        let dot: f32 = query
            .iter()
            .zip(&embedding)
            .map(|(a, b)| a * b)
            .sum::<f32>();
        let distance = (1.0 - dot / (query_norm * norm)).clamp(0.0, 2.0);
        out.push(Candidate {
            id,
            key,
            distance,
            memory_count,
        });
    }
    out.sort_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(out)
}

pub fn nearest(conn: &Connection, query: &[f32], k: usize) -> Result<Vec<Candidate>> {
    let k = k.clamp(1, MAX_K);
    let mut all = all_candidates(conn, query)?;
    all.truncate(k);
    Ok(all)
}

fn match_with_mode(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    req: &Request,
    mode: Mode,
) -> Result<Match> {
    let is_enabled = enabled(conn)?;
    let (threshold, margin) = thresholds(conn, is_enabled)?;
    let computed = group_vectors(conn, embedder, req)?;
    let has_embedding = computed.is_some();
    let (embedding, all, seed, group_key) = match computed {
        Some((vectors, seed, group_key)) => {
            let embedding = mean_normalized(&vectors)?;
            let all = all_candidates(conn, &embedding)?;
            (embedding, all, seed, group_key)
        }
        None => (Vec::new(), Vec::new(), String::new(), None),
    };
    let k = req.k.unwrap_or(DEFAULT_K).clamp(1, MAX_K);
    let candidates: Vec<Candidate> = all.iter().take(k).cloned().collect();
    let high_match = is_enabled
        && all.first().is_some_and(|top| {
            top.distance <= threshold
                && all
                    .get(1)
                    .is_none_or(|second| second.distance - top.distance >= margin)
        });
    let (chosen_key, chosen_id, basis, would_create) = if !is_enabled {
        match mode {
            Mode::ReadOnly => {
                if let Some(id) = req.subject_id {
                    let key = require_subject(conn, id)?;
                    (key, None, BASIS_DISABLED.to_string(), false)
                } else if let Some(raw) = req
                    .subject_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let (key, id) = resolve_provided(conn, raw)?;
                    (key, None, BASIS_DISABLED.to_string(), id.is_none())
                } else {
                    (String::new(), None, BASIS_DISABLED.to_string(), true)
                }
            }
            Mode::Filing => {
                if let Some(id) = req.subject_id {
                    let key = require_subject(conn, id)?;
                    (key, Some(id), BASIS_PROVIDED_ID.to_string(), false)
                } else if let Some(raw) = req
                    .subject_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let (key, id) = resolve_provided(conn, raw)?;
                    (key, id, BASIS_PROVIDED_KEY.to_string(), id.is_none())
                } else {
                    (String::new(), None, BASIS_DISABLED.to_string(), true)
                }
            }
        }
    } else if high_match {
        let top = &all[0];
        (
            top.key.clone(),
            Some(top.id),
            BASIS_EMBEDDING_MATCH.to_string(),
            false,
        )
    } else if let Some(id) = req.subject_id {
        let key = require_subject(conn, id)?;
        (key, Some(id), BASIS_PROVIDED_ID.to_string(), false)
    } else if let Some(raw) = req
        .subject_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(group_key.as_deref())
    {
        let (key, id) = resolve_provided(conn, raw)?;
        (key, id, BASIS_PROVIDED_KEY.to_string(), id.is_none())
    } else if has_embedding {
        let (key, id, would_create) = resolve_generated(conn, &seed)?;
        (key, id, BASIS_GENERATED.to_string(), would_create)
    } else {
        (
            String::new(),
            None,
            BASIS_EMBEDDER_UNAVAILABLE.to_string(),
            true,
        )
    };

    Ok(Match {
        embedding,
        candidates,
        high_match,
        threshold,
        margin,
        chosen_key,
        chosen_id,
        basis,
        would_create,
    })
}

pub fn match_request(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    req: &Request,
) -> Result<Match> {
    match_with_mode(conn, embedder, req, Mode::ReadOnly)
}

pub fn filing_decision(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    req: &Request,
) -> Result<Match> {
    match_with_mode(conn, embedder, req, Mode::Filing)
}

pub fn record_audit(
    conn: &Connection,
    matched: &Match,
    subject_id: Option<i64>,
    subject_key: &str,
    subject_created: bool,
    actor: Option<&crate::names::Pen>,
) -> Result<i64> {
    let now = record::now(conn)?;
    let detail = serde_json::json!({
        "action": "subject_filing",
        "candidates": matched.candidates.iter().map(|c| serde_json::json!({
            "key": c.key,
            "distance": c.distance,
            "memory_count": c.memory_count,
        })).collect::<Vec<_>>(),
        "chosen_key": subject_key,
        "chosen_id": subject_id,
        "basis": matched.basis,
        "subject_created": subject_created,
        "high_match": matched.high_match,
        "threshold": matched.threshold,
        "margin": matched.margin,
    })
    .to_string();
    let summary = format!("subject filing -> {subject_key} ({})", matched.basis);
    let (id, _) = record::append(
        conn,
        &record::NewRecord {
            source: "consolidator",
            kind: "run",
            level: Some("info"),
            status: Some("ok"),
            summary: &summary,
            detail: Some(&detail),
            payload: None,
            subject: Some("subject_filing"),
            trace_id: None,
            dedupe_key: None,
            actor: actor.map(crate::names::Pen::as_str),
            promoted_to: None,
            keep_until: None,
        },
        &now,
    )?;
    Ok(id)
}
