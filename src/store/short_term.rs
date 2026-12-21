use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::index;
use crate::names::Pen;
use crate::store::audience::Reader;
use crate::store::clock;
use crate::store::consolidator::audience_visible;
use crate::store::triage;

pub const MAX_INFORMATION_CHARS: usize = 250;
pub const ENABLED_PENS_KEY: &str = "short_term_enabled_pens";
pub const OVER_CAP_REFUSAL: &str = "too long: remember takes one fact up to 250 characters — split it into facts and send them one at a time";
pub const FLAG_REFUSAL: &str = "remember is not enabled for this pen (short_term_enabled_pens)";

pub const DEFAULT_REPORT_DAYS: i64 = 7;
pub const MAX_REPORT_DAYS: i64 = 365;
pub const DEFAULT_SAMPLE_LIMIT: usize = 10;
pub const MAX_SAMPLE_LIMIT: usize = 100;

const SIZE_BUCKETS: &[&str] = &[
    "0", "1-50", "51-100", "101-150", "151-200", "201-250", "251+",
];

fn enabled_for(conn: &Connection, pen: &Pen) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM config WHERE key = ?1",
            params![ENABLED_PENS_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value.is_some_and(|raw| {
        raw.split(',')
            .map(str::trim)
            .any(|name| name.eq_ignore_ascii_case(pen.as_str()))
    }))
}

fn record_refusal(conn: &Connection, pen: &Pen, size_chars: usize) -> Result<()> {
    conn.execute(
        "INSERT INTO short_term_refusal (pen, size_chars) VALUES (?1, ?2)",
        params![pen.as_str(), size_chars as i64],
    )?;
    Ok(())
}

pub fn remember(
    conn: &Connection,
    information: &str,
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<i64> {
    if !enabled_for(conn, pen)? {
        return Err(Error::Forbidden(FLAG_REFUSAL.into()));
    }
    let size = information.chars().count();
    if information.trim().is_empty() {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(
            "information is required: remember takes one fact up to 250 characters".into(),
        ));
    }
    if size > MAX_INFORMATION_CHARS {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(OVER_CAP_REFUSAL.into()));
    }
    let expiration = match expiration {
        Some(raw) => Some(clock::canonical(conn, raw)?),
        None => None,
    };
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, expiration, status) \
         VALUES (?1, ?2, 'remember', ?3, 'pending')",
        params![information, pen.as_str(), expiration],
    )?;
    let id = conn.last_insert_rowid();
    if let Err(err) = record_relearning(conn, information, pen) {
        tracing::warn!(%err, "short-term relearning lookup failed");
    }
    Ok(id)
}

fn record_relearning(conn: &Connection, information: &str, pen: &Pen) -> Result<usize> {
    let Some(expr) = index::fts::match_all_expr(information) else {
        return Ok(0);
    };
    let now = clock::now(conn)?;
    let reader = Reader::pen(pen).in_tree(conn).with_borrowed(conn);
    let candidates: Vec<(i64, String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT id, pen, audience FROM short_term_discard
              WHERE kind = 'remember'
                AND id IN (
                    SELECT rowid FROM short_term_discard_fts
                     WHERE short_term_discard_fts MATCH ?1
              )",
        )?;
        let rows = stmt.query_map(params![expr], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let ids: Vec<i64> = candidates
        .into_iter()
        .filter(|(_, author, audience)| audience_visible(&reader, author, audience.as_deref()))
        .map(|(id, _, _)| id)
        .collect();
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
pub struct ReportRefusals {
    pub count: i64,
    pub over_cap_count: i64,
    pub accepted_count: i64,
    pub rate: Option<f64>,
    pub over_cap_rate: Option<f64>,
    pub by_size_bucket: BTreeMap<String, i64>,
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
    pen: String,
    kind: String,
    audience: Option<String>,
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

pub fn report(
    conn: &Connection,
    reader: &Reader,
    days: i64,
    sample_limit: usize,
) -> Result<Report> {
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
            "SELECT id, information, pen, kind, audience, reason, discarded_at,
                    relearn_count, last_relearned_at, receipt
               FROM short_term_discard
              WHERE discarded_at >= ?1 AND discarded_at <= ?2
              ORDER BY discarded_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok(DiscardRow {
                id: r.get(0)?,
                information: r.get(1)?,
                pen: r.get(2)?,
                kind: r.get(3)?,
                audience: r.get(4)?,
                reason: r.get(5)?,
                discarded_at: r.get(6)?,
                relearn_count: r.get(7)?,
                last_relearned_at: r.get(8)?,
                receipt: r.get(9)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut discard_count = 0i64;
    let mut by_reason = BTreeMap::new();
    let mut sample = Vec::new();
    for row in discard_rows {
        if !audience_visible(reader, &row.pen, row.audience.as_deref()) {
            continue;
        }
        discard_count += 1;
        *by_reason.entry(row.reason.clone()).or_insert(0) += 1;
        if sample.len() < sample_limit {
            sample.push(DiscardSample {
                id: row.id,
                information: row.information,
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

    let relearn_rows: Vec<(i64, String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT e.discard_id, d.pen, d.audience
               FROM short_term_relearn e
               JOIN short_term_discard d ON d.id = e.discard_id
              WHERE e.at >= ?1 AND e.at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut total_relearned = 0i64;
    let mut relearned_ids = HashSet::new();
    for (id, author, audience) in relearn_rows {
        if !audience_visible(reader, &author, audience.as_deref()) {
            continue;
        }
        total_relearned += 1;
        relearned_ids.insert(id);
    }
    let relearned_rows = relearned_ids.len() as i64;

    let accepted_in_queue: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience FROM short_term
              WHERE kind = 'remember' AND created >= ?1 AND created <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let accepted_discarded: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience FROM short_term_discard
              WHERE kind = 'remember' AND created >= ?1 AND created <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let accepted_count = accepted_in_queue
        .into_iter()
        .chain(accepted_discarded)
        .filter(|(pen, audience)| audience_visible(reader, pen, audience.as_deref()))
        .count() as i64;

    let refusal_rows: Vec<(String, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, size_chars FROM short_term_refusal
              WHERE at >= ?1 AND at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut refusal_count = 0i64;
    let mut over_cap_count = 0i64;
    let mut by_size_bucket: BTreeMap<String, i64> =
        SIZE_BUCKETS.iter().map(|b| ((*b).to_string(), 0)).collect();
    for (pen, size_chars) in refusal_rows {
        if !audience_visible(reader, &pen, None) {
            continue;
        }
        refusal_count += 1;
        if size_chars > MAX_INFORMATION_CHARS as i64 {
            over_cap_count += 1;
        }
        *by_size_bucket
            .entry(size_bucket(size_chars).to_string())
            .or_insert(0) += 1;
    }
    let attempts = refusal_count + accepted_count;
    let rate = (attempts > 0).then(|| refusal_count as f64 / attempts as f64);
    let over_cap_rate = (attempts > 0).then(|| over_cap_count as f64 / attempts as f64);

    let latency_rows: Vec<(String, Option<String>, Option<i64>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience,
                    CAST(strftime('%s', resolved_at) - strftime('%s', created) AS INTEGER)
               FROM short_term
              WHERE kind = 'remember'
                AND status = 'filed'
                AND resolved_at IS NOT NULL
                AND resolved_at >= ?1 AND resolved_at <= ?2",
        )?;
        let rows = stmt.query_map(params![since, until], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut latencies: Vec<i64> = latency_rows
        .into_iter()
        .filter(|(pen, audience, _)| audience_visible(reader, pen, audience.as_deref()))
        .filter_map(|(_, _, secs)| secs)
        .map(|s| s.max(0))
        .collect();
    latencies.sort_unstable();
    let filed_count = latencies.len() as i64;
    let p50_seconds = percentile(&latencies, 0.5);
    let p90_seconds = percentile(&latencies, 0.9);

    let pending_rows: Vec<(String, Option<String>, String)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience, created FROM short_term
              WHERE kind = 'remember'
                AND status = 'pending'
                AND (expiration IS NULL OR expiration > ?1)",
        )?;
        let rows = stmt.query_map(params![until], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut pending = 0i64;
    let mut oldest_created: Option<String> = None;
    for (pen, audience, created) in pending_rows {
        if !audience_visible(reader, &pen, audience.as_deref()) {
            continue;
        }
        pending += 1;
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

    let grouped_rows: Vec<(String, Option<String>, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pen, audience, group_id FROM short_term
              WHERE kind = 'remember'
                AND status = 'grouped'
                AND (expiration IS NULL OR expiration > ?1)",
        )?;
        let rows = stmt.query_map(params![until], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut grouped = 0i64;
    let mut group_sizes: HashMap<String, i64> = HashMap::new();
    for (pen, audience, group_id) in grouped_rows {
        if !audience_visible(reader, &pen, audience.as_deref()) {
            continue;
        }
        grouped += 1;
        if let Some(group_id) = group_id {
            *group_sizes.entry(group_id).or_insert(0) += 1;
        }
    }
    let groups_of_one = group_sizes.values().filter(|&&n| n == 1).count() as i64;

    let discarded_rows: Vec<(String, Option<String>)> = {
        let mut stmt =
            conn.prepare("SELECT pen, audience FROM short_term_discard WHERE kind = 'remember'")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let discarded = discarded_rows
        .into_iter()
        .filter(|(pen, audience)| audience_visible(reader, pen, audience.as_deref()))
        .count() as i64;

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

fn lexical_targets(conn: &Connection, information: &str, pen: &Pen) -> Result<Vec<String>> {
    let reader = Reader::pen(pen).in_tree(conn).with_borrowed(conn);
    let visible = reader.visible_ids(conn)?;
    let hits = crate::index::fts::search(conn, information, 200)?;
    let mut keys = BTreeSet::new();
    for hit in hits {
        if visible.as_ref().is_some_and(|set| !set.contains(&hit.id)) {
            continue;
        }
        if let Some(mem) = crate::store::get_by_id(conn, hit.id)? {
            keys.insert(mem.key.to_string());
        }
    }
    Ok(keys.into_iter().collect())
}

fn resolve_target(conn: &Connection, information: &str, pen: &Pen) -> Result<Option<String>> {
    let trimmed = information.trim();
    if let Some(key) = exact_live_key(conn, trimmed)? {
        return Ok(Some(key));
    }
    let targets = lexical_targets(conn, trimmed, pen)?;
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
    let Some(target_key) = resolve_target(conn, information, pen)? else {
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
    let target_hash = triage::content_hash(&mem);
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
