use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::clock;

pub const MAX_INFORMATION_CHARS: usize = 250;
pub const MAX_FACTS: usize = 20;
pub const MAX_AFFECTS: usize = 16;
pub const MAX_TAGS: usize = 8;
pub const MAX_TAG_CHARS: usize = 64;
pub const OVER_CAP_REFUSAL: &str = "too long: learn takes facts up to 250 characters each — split the long fact and send the facts one at a time";

pub const DEFAULT_REPORT_DAYS: i64 = 7;
pub const MAX_REPORT_DAYS: i64 = 365;
pub const DEFAULT_SAMPLE_LIMIT: usize = 10;
pub const MAX_SAMPLE_LIMIT: usize = 100;

const SIZE_BUCKETS: &[&str] = &[
    "0", "1-50", "51-100", "101-150", "151-200", "201-250", "251+",
];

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

fn encode_list(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string())
}

fn record_refusal(
    conn: &Connection,
    pen: &Pen,
    about: &str,
    facts: &[String],
    size_chars: usize,
    reason: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM short_term_refusal WHERE keep_until <= datetime('now')",
        [],
    )?;
    conn.execute(
        "INSERT INTO short_term_refusal (pen, about, facts, size_chars, reason) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            pen.as_str(),
            about,
            encode_list(facts),
            size_chars as i64,
            reason
        ],
    )?;
    Ok(())
}

pub(crate) fn parse_facts(raw: &str, information: &str) -> Vec<String> {
    let parsed: Vec<String> = serde_json::from_str(raw).unwrap_or_default();
    if parsed.is_empty() && !information.is_empty() {
        vec![information.to_string()]
    } else {
        parsed
    }
}

pub(crate) fn parse_tags(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub(crate) fn parse_affects(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn exact_subject_lookup(conn: &Connection, key: &str) -> Result<(Option<i64>, bool)> {
    // Returns (subject_id, was_known_key). Known key = subject.key hit, or memory.key hit
    // (legacy row: attach its subject_id if any, else null -> backfill-on-touch at filing).
    let subject: Option<i64> = conn
        .query_row("SELECT id FROM subject WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(id) = subject {
        return Ok((Some(id), true));
    }
    let mem: Option<Option<i64>> = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(subject_id) = mem {
        return Ok((subject_id, true));
    }
    Ok((None, false))
}

pub fn learn(
    conn: &Connection,
    subject_key: &str,
    facts: &[String],
    tags: &[String],
    affects: &[String],
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<Vec<i64>> {
    let size = facts.iter().map(|f| f.chars().count()).max().unwrap_or(0);
    let mut clean_facts: Vec<String> = facts.iter().map(|f| f.trim().to_string()).collect();
    let raw_key = subject_key.trim();
    if raw_key.is_empty() {
        record_refusal(conn, pen, raw_key, facts, size, "subject_key_required")?;
        return Err(Error::Invalid(format!(
            "subject_key is required: learn takes the key of the subject the facts are about — {}",
            crate::store::subject::SUBJECT_KEY_HELP
        )));
    }
    // Raw-string exact lookup first: reuse of an existing key is always accepted,
    // never refused by the shape/length cap.
    let (mut resolved_subject_id, known_key) = exact_subject_lookup(conn, raw_key)?;
    let mut key = raw_key.to_string();
    if !known_key {
        // One shared rule with #491's subject helpers (no drift between learn and upsert).
        key = match crate::store::subject::validate_new_key_with_reason(raw_key) {
            Ok(key) => key,
            Err((reason, err)) => {
                record_refusal(conn, pen, raw_key, facts, size, reason)?;
                return Err(err);
            }
        };
        let (id, _) = exact_subject_lookup(conn, &key)?;
        resolved_subject_id = id;
    }
    clean_facts.retain(|f| !f.is_empty());
    if clean_facts.is_empty() {
        record_refusal(conn, pen, raw_key, facts, size, "facts_required")?;
        return Err(Error::Invalid(
            "facts are required: learn takes one or more facts".into(),
        ));
    }
    if clean_facts.len() > MAX_FACTS {
        record_refusal(conn, pen, raw_key, facts, size, "too_many_facts")?;
        return Err(Error::Invalid(format!(
            "too many facts: learn takes at most {MAX_FACTS} facts at a time"
        )));
    }
    if let Some(longest) = clean_facts
        .iter()
        .map(|f| f.chars().count())
        .max()
        .filter(|n| *n > MAX_INFORMATION_CHARS)
    {
        record_refusal(conn, pen, raw_key, facts, longest, "over_cap")?;
        return Err(Error::Invalid(OVER_CAP_REFUSAL.into()));
    }
    let mut clean_tags: Vec<String> = Vec::new();
    for tag in tags {
        let Some(norm) = crate::store::tags::normalize(tag) else {
            return Err(Error::Invalid("tags must be non-empty".into()));
        };
        if norm.chars().count() > MAX_TAG_CHARS {
            return Err(Error::Invalid(format!(
                "tag is too long: keep each tag to {MAX_TAG_CHARS} characters"
            )));
        }
        if !clean_tags.contains(&norm) {
            clean_tags.push(norm);
        }
    }
    if clean_tags.len() > MAX_TAGS {
        return Err(Error::Invalid(format!(
            "too many tags: learn takes at most {MAX_TAGS} tags"
        )));
    }
    let mut clean_affects: Vec<String> = Vec::new();
    for raw in affects {
        let key = crate::names::Key::new(raw)?;
        let key = key.as_str().to_string();
        if !clean_affects.contains(&key) {
            clean_affects.push(key);
        }
    }
    if clean_affects.len() > MAX_AFFECTS {
        return Err(Error::Invalid(format!(
            "too many affects: learn takes at most {MAX_AFFECTS} memory keys"
        )));
    }
    let expiration = match expiration {
        Some(raw) => Some(clock::canonical(conn, raw)?),
        None => None,
    };
    let tags_json = encode_list(&clean_tags);
    let affects_json = encode_list(&clean_affects);
    let mut ids = Vec::with_capacity(clean_facts.len());
    {
        let tx = conn.unchecked_transaction()?;
        for fact in &clean_facts {
            let information = format!("{key}\n{fact}");
            let facts_json = encode_list(std::slice::from_ref(fact));
            tx.execute(
                "INSERT INTO short_term \
                   (information, subject_key, subject_id, facts, tags, affects, pen, kind, expiration, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'remember', ?8, 'pending')",
                params![
                    information,
                    key,
                    resolved_subject_id,
                    facts_json,
                    tags_json,
                    affects_json,
                    pen.as_str(),
                    expiration
                ],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.commit()?;
    }
    for fact in &clean_facts {
        if let Err(err) = record_relearning(conn, fact, pen) {
            tracing::warn!(%err, "short-term relearning lookup failed");
        }
    }
    Ok(ids)
}

fn record_relearning(conn: &Connection, information: &str, _pen: &Pen) -> Result<usize> {
    let Some(expr) = index::fts::match_all_expr(information) else {
        return Ok(0);
    };
    let now = clock::now(conn)?;
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM short_term_discard
              WHERE kind = 'remember'
                AND id IN (
                    SELECT rowid FROM short_term_discard_fts
                     WHERE short_term_discard_fts MATCH ?1
              )",
        )?;
        let rows = stmt.query_map(params![expr], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if ids.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    for id in &ids {
        tx.execute(
            "UPDATE short_term_discard
                SET relearn_count = relearn_count + 1, last_relearned_at = ?1
              WHERE id = ?2",
            params![now, id],
        )?;
        tx.execute(
            "INSERT INTO short_term_relearn (discard_id, at) VALUES (?1, ?2)",
            params![id, now],
        )?;
    }
    tx.commit()?;
    Ok(ids.len())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub window: ReportWindow,
    pub discard: ReportDiscard,
    pub refusals: ReportRefusals,
    pub latency: ReportLatency,
    pub queue: ReportQueue,
    pub counters: ReportCounters,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportCounters {
    /// Structural actions from consolidator record rows in the window (detail.action only).
    pub rebalances: i64,
    pub splits: i64,
    pub merges: i64,
    /// Memory rows that received filed facts from >1 distinct normalised subject_key in the window.
    pub cross_subject_flags: i64,
    /// Learn rows created in the window whose subject_key matched an existing subject at learn time.
    pub subject_key_exact_hits: i64,
    pub subject_key_learns: i64,
    pub subject_key_exact_hit_rate: Option<f64>,
    /// New subjects minted in the window.
    pub new_subjects: i64,
    pub new_subjects_per_day: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportWindow {
    pub days: i64,
    pub since: String,
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscardSample {
    pub id: i64,
    pub information: String,
    pub about: String,
    pub facts: Vec<String>,
    pub tags: Vec<String>,
    pub pen: String,
    pub kind: String,
    pub reason: String,
    pub discarded_at: String,
    pub relearn_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_relearned_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportDiscard {
    pub count: i64,
    pub by_reason: BTreeMap<String, i64>,
    pub sample: Vec<DiscardSample>,
    pub total_relearned: i64,
    pub relearned_rows: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefusalSample {
    pub id: i64,
    pub about: String,
    pub facts: Vec<String>,
    pub pen: String,
    pub size_chars: i64,
    pub reason: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportRefusals {
    pub count: i64,
    pub over_cap_count: i64,
    pub accepted_count: i64,
    pub rate: Option<f64>,
    pub over_cap_rate: Option<f64>,
    pub by_size_bucket: BTreeMap<String, i64>,
    pub sample: Vec<RefusalSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportLatency {
    pub filed_count: i64,
    pub p50_seconds: Option<i64>,
    pub p90_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportQueue {
    pub pending: i64,
    pub oldest_pending_age_s: Option<i64>,
    pub grouped: i64,
    pub discarded: i64,
    pub groups_of_one: i64,
}

struct DiscardRow {
    id: i64,
    information: String,
    about: String,
    facts: String,
    tags: String,
    pen: String,
    kind: String,
    reason: String,
    discarded_at: String,
    relearn_count: i64,
    last_relearned_at: Option<String>,
    receipt: Option<String>,
}

fn size_bucket(size: i64) -> &'static str {
    match size {
        s if s <= 0 => "0",
        1..=50 => "1-50",
        51..=100 => "51-100",
        101..=150 => "101-150",
        151..=200 => "151-200",
        201..=250 => "201-250",
        _ => "251+",
    }
}

fn percentile(sorted: &[i64], p: f64) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize)
        .max(1)
        .min(sorted.len());
    Some(sorted[rank - 1])
}

fn age_seconds(conn: &Connection, now: &str, created: &str) -> Result<i64> {
    let age = conn.query_row(
        "SELECT CAST(strftime('%s', ?1) - strftime('%s', ?2) AS INTEGER)",
        params![now, created],
        |r| r.get::<_, Option<i64>>(0),
    )?;
    Ok(age.unwrap_or(0).max(0))
}

pub fn report(conn: &Connection, days: i64, sample_limit: usize) -> Result<Report> {
    let days = days.clamp(1, MAX_REPORT_DAYS);
    let sample_limit = sample_limit.clamp(1, MAX_SAMPLE_LIMIT);
    let until = clock::now(conn)?;
    let since: String = conn.query_row(
        "SELECT datetime(?1, ?2)",
        params![until, format!("-{days} days")],
        |r| r.get(0),
    )?;

    let discard_rows: Vec<DiscardRow> = {
        let mut stmt = conn.prepare(
            "SELECT id, information, about, facts, tags, pen, kind, reason,
                    discarded_at, relearn_count, last_relearned_at, receipt
               FROM short_term_discard
              WHERE discarded_at >= ?1 AND discarded_at <= ?2
              ORDER BY discarded_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            let information: String = r.get(1)?;
            let facts_raw: String = r.get(3)?;
            Ok(DiscardRow {
                id: r.get(0)?,
                about: r.get(2)?,
                facts: facts_raw,
                tags: r.get(4)?,
                information,
                pen: r.get(5)?,
                kind: r.get(6)?,
                reason: r.get(7)?,
                discarded_at: r.get(8)?,
                relearn_count: r.get(9)?,
                last_relearned_at: r.get(10)?,
                receipt: r.get(11)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut discard_count = 0i64;
    let mut by_reason = BTreeMap::new();
    let mut sample = Vec::new();
    for row in discard_rows {
        discard_count += 1;
        *by_reason.entry(row.reason.clone()).or_insert(0) += 1;
        if sample.len() < sample_limit {
            let facts = parse_facts(&row.facts, &row.information);
            sample.push(DiscardSample {
                id: row.id,
                information: row.information,
                about: row.about,
                facts,
                tags: parse_tags(&row.tags),
                pen: row.pen,
                kind: row.kind,
                reason: row.reason,
                discarded_at: row.discarded_at,
                relearn_count: row.relearn_count,
                last_relearned_at: row.last_relearned_at,
                receipt: row.receipt,
            });
        }
    }

    let relearn_rows: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT e.discard_id
               FROM short_term_relearn e
               JOIN short_term_discard d ON d.id = e.discard_id
              WHERE e.at >= ?1 AND e.at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut total_relearned = 0i64;
    let mut relearned_ids = HashSet::new();
    for id in relearn_rows {
        total_relearned += 1;
        relearned_ids.insert(id);
    }
    let relearned_rows = relearned_ids.len() as i64;

    let accepted_count: i64 = {
        let a: i64 = conn.query_row(
            "SELECT count(*) FROM short_term \
              WHERE kind = 'remember' AND created >= ?1 AND created <= ?2",
            params![since, until],
            |r| r.get(0),
        )?;
        let b: i64 = conn.query_row(
            "SELECT count(*) FROM short_term_discard \
              WHERE kind = 'remember' AND created >= ?1 AND created <= ?2",
            params![since, until],
            |r| r.get(0),
        )?;
        a + b
    };

    let refusal_rows: Vec<(i64, String, String, String, i64, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, pen, about, facts, size_chars, reason, at FROM short_term_refusal
              WHERE at >= ?1 AND at <= ?2
                AND (keep_until IS NULL OR keep_until > ?2)
              ORDER BY at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut refusal_count = 0i64;
    let mut over_cap_count = 0i64;
    let mut refusal_sample = Vec::new();
    let mut by_size_bucket: BTreeMap<String, i64> =
        SIZE_BUCKETS.iter().map(|b| ((*b).to_string(), 0)).collect();
    for (id, pen, about, facts, size_chars, reason, at) in refusal_rows {
        refusal_count += 1;
        if size_chars > MAX_INFORMATION_CHARS as i64 {
            over_cap_count += 1;
        }
        *by_size_bucket
            .entry(size_bucket(size_chars).to_string())
            .or_insert(0) += 1;
        if refusal_sample.len() < sample_limit {
            refusal_sample.push(RefusalSample {
                id,
                about,
                facts: serde_json::from_str(&facts).unwrap_or_default(),
                pen,
                size_chars,
                reason,
                at,
            });
        }
    }
    let attempts = refusal_count + accepted_count;
    let rate = (attempts > 0).then(|| refusal_count as f64 / attempts as f64);
    let over_cap_rate = (attempts > 0).then(|| over_cap_count as f64 / attempts as f64);

    let latency_rows: Vec<Option<i64>> = {
        let mut stmt = conn.prepare(
            "SELECT CAST(strftime('%s', resolved_at) - strftime('%s', created) AS INTEGER)
               FROM short_term
              WHERE kind = 'remember'
                AND status = 'filed'
                AND resolved_at IS NOT NULL
                AND resolved_at >= ?1 AND resolved_at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut latencies: Vec<i64> = latency_rows
        .into_iter()
        .flatten()
        .map(|s| s.max(0))
        .collect();
    latencies.sort_unstable();
    let filed_count = latencies.len() as i64;
    let p50_seconds = percentile(&latencies, 0.5);
    let p90_seconds = percentile(&latencies, 0.9);

    let pending_rows: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT created FROM short_term
              WHERE kind = 'remember'
                AND status = 'pending'
                AND (expiration IS NULL OR expiration > ?1)",
        )?;
        let rows = stmt.query_map(params![until], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let pending = pending_rows.len() as i64;
    let mut oldest_created: Option<String> = None;
    for created in pending_rows {
        if oldest_created
            .as_deref()
            .is_none_or(|oldest| created.as_str() < oldest)
        {
            oldest_created = Some(created);
        }
    }
    let oldest_pending_age_s = match oldest_created {
        Some(created) => Some(age_seconds(conn, &until, &created)?),
        None => None,
    };

    let grouped_rows: Vec<Option<String>> = {
        let mut stmt = conn.prepare(
            "SELECT group_id FROM short_term
              WHERE kind = 'remember'
                AND status = 'grouped'
                AND (expiration IS NULL OR expiration > ?1)",
        )?;
        let rows = stmt.query_map(params![until], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let grouped = grouped_rows.len() as i64;
    let mut group_sizes: HashMap<String, i64> = HashMap::new();
    for group_id in grouped_rows.into_iter().flatten() {
        *group_sizes.entry(group_id).or_insert(0) += 1;
    }
    let groups_of_one = group_sizes.values().filter(|&&n| n == 1).count() as i64;

    let discarded: i64 = conn.query_row(
        "SELECT count(*) FROM short_term_discard WHERE kind = 'remember'",
        [],
        |r| r.get(0),
    )?;

    // Report counters (#495): structural actions from record detail.action only (record rows are
    // content-free), cross-subject flags from filed short_term rows, subject_key exact-hit rate
    // and new subjects minted in the window. same_entity true/false counts live on the
    // short_term_neighbours response (they are a property of the candidate call, not persisted).
    let mut rebalances = 0i64;
    let mut splits = 0i64;
    let mut merges = 0i64;
    {
        let mut stmt = conn.prepare(
            "SELECT detail FROM record
              WHERE source = 'consolidator' AND kind = 'run'
                AND at >= ?1 AND at <= ?2 AND detail IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![since, until], |r| r.get::<_, String>(0))?;
        for row in rows {
            let detail = row?;
            let action = serde_json::from_str::<serde_json::Value>(&detail)
                .ok()
                .and_then(|v| v.get("action").and_then(|a| a.as_str()).map(str::to_string));
            match action.as_deref() {
                Some("rebalance") => rebalances += 1,
                Some("split") => splits += 1,
                Some("merge") => merges += 1,
                _ => {}
            }
        }
    }

    let cross_subject_flags: i64 = {
        let mut stmt = conn.prepare(
            "SELECT filed_key, subject_key FROM short_term
              WHERE status = 'filed' AND kind = 'remember' AND filed_key IS NOT NULL
                AND resolved_at IS NOT NULL AND resolved_at >= ?1 AND resolved_at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut by_key: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows {
            let (filed_key, subject_key) = row?;
            by_key
                .entry(filed_key)
                .or_default()
                .insert(normalise_subject_key(&subject_key));
        }
        by_key.values().filter(|keys| keys.len() > 1).count() as i64
    };

    let (subject_key_exact_hits, subject_key_learns): (i64, i64) = {
        let mut stmt = conn.prepare(
            "SELECT st.subject_id, st.created, s.created
               FROM short_term st
               LEFT JOIN subject s ON s.id = st.subject_id
              WHERE st.kind = 'remember' AND st.created >= ?1 AND st.created <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut learns = 0i64;
        let mut hits = 0i64;
        for row in rows {
            let (subject_id, created, subject_created) = row?;
            learns += 1;
            if subject_id.is_some()
                && subject_created
                    .as_deref()
                    .is_some_and(|subject_created| subject_created <= created.as_str())
            {
                hits += 1;
            }
        }
        (hits, learns)
    };
    let subject_key_exact_hit_rate =
        (subject_key_learns > 0).then(|| subject_key_exact_hits as f64 / subject_key_learns as f64);
    let new_subjects: i64 = conn.query_row(
        "SELECT count(*) FROM subject WHERE created >= ?1 AND created <= ?2",
        params![since, until],
        |r| r.get(0),
    )?;
    let new_subjects_per_day = new_subjects as f64 / days.max(1) as f64;

    Ok(Report {
        window: ReportWindow { days, since, until },
        discard: ReportDiscard {
            count: discard_count,
            by_reason,
            sample,
            total_relearned,
            relearned_rows,
        },
        refusals: ReportRefusals {
            count: refusal_count,
            over_cap_count,
            accepted_count,
            rate,
            over_cap_rate,
            by_size_bucket,
            sample: refusal_sample,
        },
        latency: ReportLatency {
            filed_count,
            p50_seconds,
            p90_seconds,
        },
        queue: ReportQueue {
            pending,
            oldest_pending_age_s,
            grouped,
            discarded,
            groups_of_one,
        },
        counters: ReportCounters {
            rebalances,
            splits,
            merges,
            cross_subject_flags,
            subject_key_exact_hits,
            subject_key_learns,
            subject_key_exact_hit_rate,
            new_subjects,
            new_subjects_per_day,
        },
    })
}

pub const NO_SUCH_TARGET: &str = "no such target";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForgetQueued {
    pub id: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn exact_live_key(conn: &Connection, information: &str) -> Result<Option<String>> {
    let now = clock::now(conn)?;
    let Some(mem) = crate::store::get(conn, information)? else {
        return Ok(None);
    };
    Ok(clock::live(mem.keep_until.as_deref(), &now).then(|| mem.key.to_string()))
}

fn lexical_targets(conn: &Connection, information: &str) -> Result<Vec<String>> {
    let hits = crate::index::fts::search(conn, information, 200)?;
    let mut keys = BTreeSet::new();
    for hit in hits {
        if let Some(mem) = crate::store::get_by_id(conn, hit.id)? {
            keys.insert(mem.key.to_string());
        }
    }
    Ok(keys.into_iter().collect())
}

fn resolve_target(conn: &Connection, information: &str) -> Result<Option<String>> {
    let trimmed = information.trim();
    if let Some(key) = exact_live_key(conn, trimmed)? {
        return Ok(Some(key));
    }
    let targets = lexical_targets(conn, trimmed)?;
    match targets.len() {
        0 => Ok(None),
        1 => Ok(targets.into_iter().next()),
        _ => Err(Error::Invalid(format!(
            "forget matched multiple memories: {} — name the memory key",
            targets.join(", ")
        ))),
    }
}

fn record_discard(
    conn: &Connection,
    information: &str,
    pen: &Pen,
    reason: &str,
    now: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO short_term_discard (information, pen, kind, created, reason) \
         VALUES (?1, ?2, 'forget', ?3, ?4)",
        params![information, pen.as_str(), now, reason],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn forget(conn: &Connection, information: &str, pen: &Pen) -> Result<ForgetQueued> {
    if information.trim().is_empty() {
        return Err(Error::Invalid(
            "information is required: forget takes a memory key or words naming one".into(),
        ));
    }
    let Some(target_key) = resolve_target(conn, information)? else {
        let now = clock::now(conn)?;
        let id = record_discard(conn, information, pen, NO_SUCH_TARGET, &now)?;
        return Ok(ForgetQueued {
            id,
            status: "discarded".to_string(),
            target_key: None,
            target_hash: None,
            reason: Some(NO_SUCH_TARGET.to_string()),
        });
    };
    crate::store::guard_protected_lease(conn, &target_key, Some(pen))?;
    crate::store::may_write(conn, &target_key, Some(pen))?;
    let mem = crate::store::get(conn, &target_key)?
        .ok_or_else(|| Error::NotFound(format!("no such memory: {target_key}")))?;
    let target_hash = crate::store::content_hash(&mem);
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, target_key, target_hash, status) \
         VALUES (?1, ?2, 'forget', ?3, ?4, 'pending')",
        params![information, pen.as_str(), target_key, target_hash],
    )?;
    Ok(ForgetQueued {
        id: conn.last_insert_rowid(),
        status: "pending".to_string(),
        target_key: Some(target_key),
        target_hash: Some(target_hash),
        reason: None,
    })
}
