//! THE OCCURRENCE SHELF (#342). A memory is a claim; a record is an occurrence or a
//! time-sensitive observation. Records are a buffer: digested by a reader, then pruned;
//! observations expire by `keep_until`. No vector, no memory edge, never in memory search.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DEFAULT_OBSERVE_TTL_SECS: i64 = 7 * 86_400;
pub const DEFAULT_HOLD_SECS: i64 = 86_400;
const LEVELS: [&str; 5] = ["debug", "info", "warn", "error", "critical"];
const TERMINAL: [&str; 4] = ["ok", "failed", "skipped", "resolved"];

const COLUMNS: &str = "id, at, source, kind, level, status, summary, detail, payload, subject, \
                       trace_id, actor, dedupe_key, promoted_to, observed_at, keep_until, digested_at";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: i64,
    pub at: String,
    pub source: String,
    pub kind: String,
    pub level: String,
    pub status: Option<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promoted_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digested_at: Option<String>,
}

pub struct NewRecord<'a> {
    pub source: &'a str,
    pub kind: &'a str,
    pub level: Option<&'a str>,
    pub status: Option<&'a str>,
    pub summary: &'a str,
    pub detail: Option<&'a str>,
    pub payload: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub trace_id: Option<&'a str>,
    pub dedupe_key: Option<&'a str>,
    pub actor: Option<&'a str>,
    pub promoted_to: Option<&'a str>,
    pub keep_until: Option<&'a str>,
}

#[derive(Debug, Default)]
pub struct Filter<'a> {
    pub source: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub trace_id: Option<&'a str>,
    pub status: Option<&'a str>,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
    pub limit: i64,
    pub include_detail: bool,
    pub include_expired: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DigestReport {
    pub consumed: usize,
    pub rows: Vec<Record>,
    pub held_rows: i64,
    pub held_traces: i64,
    pub oldest_held: Option<String>,
    pub waiting: i64,
}

fn row_to_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
    Ok(Record {
        id: r.get(0)?,
        at: r.get(1)?,
        source: r.get(2)?,
        kind: r.get(3)?,
        level: r.get(4)?,
        status: r.get(5)?,
        summary: r.get(6)?,
        detail: r.get(7)?,
        payload: r.get(8)?,
        subject: r.get(9)?,
        trace_id: r.get(10)?,
        actor: r.get(11)?,
        dedupe_key: r.get(12)?,
        promoted_to: r.get(13)?,
        observed_at: r.get(14)?,
        keep_until: r.get(15)?,
        digested_at: r.get(16)?,
    })
}

pub fn now(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT datetime('now')", [], |r| r.get(0))?)
}

fn normalize_time(conn: &Connection, raw: &str, what: &str) -> Result<String> {
    conn.query_row("SELECT datetime(?1)", params![raw], |r| {
        r.get::<_, Option<String>>(0)
    })?
    .ok_or_else(|| Error::Invalid(format!("`{what}` is not a date/time: {raw:?}")))
}

fn check_summary(field: &str, summary: &str) -> Result<()> {
    let s = summary.trim();
    if s.is_empty() {
        return Err(Error::Invalid(format!("`{field}` is required: one line")));
    }
    if s.contains('\n') || s.contains('\r') {
        return Err(Error::Invalid(format!(
            "`{field}` must be ONE line — put the evidence in `detail`"
        )));
    }
    if s.chars().count() > 500 {
        return Err(Error::Invalid(format!(
            "`{field}` is capped at 500 chars — put the evidence in `detail`"
        )));
    }
    Ok(())
}

fn clean_source(source: &str) -> &str {
    let s = source.trim();
    if s.is_empty() { "task" } else { s }
}

fn clean_kind(kind: &str) -> &str {
    let s = kind.trim();
    if s.is_empty() { "run" } else { s }
}

fn level_or_default(level: Option<&str>) -> Result<String> {
    let l = level.unwrap_or("info").trim().to_ascii_lowercase();
    if !LEVELS.contains(&l.as_str()) {
        return Err(Error::Invalid(format!(
            "unknown level `{l}`; expected one of {}",
            LEVELS.join("|")
        )));
    }
    Ok(l)
}

pub fn append(conn: &Connection, rec: &NewRecord<'_>, now: &str) -> Result<(i64, bool)> {
    check_summary("summary", rec.summary)?;
    let level = level_or_default(rec.level)?;
    let source = clean_source(rec.source);
    let kind = clean_kind(rec.kind);
    let keep_until = match rec.keep_until {
        Some(v) if !v.trim().is_empty() => Some(normalize_time(conn, v, "keep_until")?),
        _ => None,
    };
    let inserted = conn.execute(
        "INSERT INTO record (at, source, kind, level, status, summary, detail, payload, subject, \
         trace_id, actor, dedupe_key, promoted_to, keep_until) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT(source, dedupe_key) DO NOTHING",
        params![
            now,
            source,
            kind,
            level,
            rec.status,
            rec.summary.trim(),
            rec.detail,
            rec.payload,
            rec.subject,
            rec.trace_id,
            rec.actor,
            rec.dedupe_key,
            rec.promoted_to,
            keep_until,
        ],
    )?;
    if inserted > 0 {
        return Ok((conn.last_insert_rowid(), true));
    }
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM record WHERE source = ?1 AND dedupe_key = ?2",
            params![source, rec.dedupe_key],
            |r| r.get(0),
        )
        .optional()?;
    match id {
        Some(id) => Ok((id, false)),
        None => Err(Error::Internal(
            "record insert conflicted but the existing row was not found".into(),
        )),
    }
}

pub struct Observation<'a> {
    pub source: &'a str,
    pub subject: &'a str,
    pub value: &'a str,
    pub detail: Option<&'a str>,
    pub keep_until: Option<&'a str>,
    pub dedupe_key: Option<&'a str>,
    pub actor: Option<&'a str>,
}

/// A time-sensitive fact about a subject: latest wins by `(source, subject)`, and it
/// expires at `keep_until` (default 7 days).
pub fn observe(conn: &Connection, obs: &Observation<'_>, now: &str) -> Result<(i64, bool)> {
    let Observation {
        source,
        subject,
        value,
        detail,
        keep_until,
        dedupe_key,
        actor,
    } = *obs;
    check_summary("value", value)?;
    if subject.trim().is_empty() {
        return Err(Error::Invalid(
            "`subject` is required for an observation: what is this about (e.g. `pr/192/head`)"
                .into(),
        ));
    }
    let keep = match keep_until {
        Some(v) if !v.trim().is_empty() => normalize_time(conn, v, "keep_until")?,
        _ => conn.query_row(
            "SELECT datetime(?1, ?2)",
            params![now, format!("+{DEFAULT_OBSERVE_TTL_SECS} seconds")],
            |r| r.get::<_, String>(0),
        )?,
    };
    let rec = NewRecord {
        source,
        kind: "observation",
        level: Some("info"),
        status: Some("ok"),
        summary: value,
        detail,
        payload: None,
        subject: Some(subject),
        trace_id: None,
        dedupe_key,
        actor,
        promoted_to: None,
        keep_until: Some(&keep),
    };
    let (id, inserted) = append(conn, &rec, now)?;
    if inserted {
        conn.execute(
            "UPDATE record SET observed_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
    }
    Ok((id, inserted))
}

pub fn close(
    conn: &Connection,
    trace: &str,
    summary: &str,
    actor: Option<&str>,
    now: &str,
) -> Result<i64> {
    if trace.trim().is_empty() {
        return Err(Error::Invalid("`trace` is required".into()));
    }
    let summary = if summary.trim().is_empty() {
        "resolved"
    } else {
        summary
    };
    let source: Option<String> = conn
        .query_row(
            "SELECT source FROM record WHERE trace_id = ?1 ORDER BY id DESC LIMIT 1",
            params![trace],
            |r| r.get(0),
        )
        .optional()?;
    let Some(source) = source else {
        return Err(Error::Invalid(format!(
            "no records on trace `{trace}` — a close describes a trace that exists"
        )));
    };
    let (id, _) = append(
        conn,
        &NewRecord {
            source: &source,
            kind: "resolved",
            level: Some("info"),
            status: Some("resolved"),
            summary,
            detail: None,
            payload: None,
            subject: None,
            trace_id: Some(trace),
            dedupe_key: None,
            actor,
            promoted_to: None,
            keep_until: None,
        },
        now,
    )?;
    Ok(id)
}

fn select_filtered(
    conn: &Connection,
    filter: &Filter<'_>,
    now: &str,
    search: Option<&str>,
) -> Result<Vec<Record>> {
    let limit = if filter.limit <= 0 {
        50
    } else {
        filter.limit.min(500)
    };
    let like_kind = filter.kind;
    let sql = format!(
        "SELECT {COLUMNS} FROM record r \
         WHERE (?1 IS NULL OR r.source = ?1) \
           AND (?2 IS NULL OR r.kind = ?2) \
           AND (?3 IS NULL OR r.subject = ?3) \
           AND (?4 IS NULL OR r.trace_id = ?4) \
           AND (?5 IS NULL OR r.status = ?5) \
           AND (?6 IS NULL OR datetime(r.at) >= datetime(?6)) \
           AND (?7 IS NULL OR datetime(r.at) <= datetime(?7)) \
           AND (?8 OR r.kind <> 'observation' OR r.keep_until IS NULL OR r.keep_until > ?9) \
           AND (?10 IS NULL OR r.id IN (SELECT rowid FROM record_fts WHERE record_fts MATCH ?10)) \
         ORDER BY r.id DESC LIMIT ?11"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![
            filter.source,
            like_kind,
            filter.subject,
            filter.trace_id,
            filter.status,
            filter.since,
            filter.until,
            filter.include_expired,
            now,
            search,
            limit
        ],
        row_to_record,
    )?;
    let mut out = Vec::new();
    for row in rows {
        let mut rec = row?;
        if !filter.include_detail {
            rec.detail = None;
        }
        out.push(rec);
    }
    Ok(out)
}

pub fn list(conn: &Connection, filter: &Filter<'_>, now: &str) -> Result<Vec<Record>> {
    select_filtered(conn, filter, now, None)
}

/// FTS over summary/detail/subject. Tokens are quoted so punctuation in a search phrase
/// cannot be parsed as FTS syntax.
pub fn search(
    conn: &Connection,
    query: &str,
    limit: i64,
    include_detail: bool,
    include_expired: bool,
    now: &str,
) -> Result<Vec<Record>> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Error::Invalid("record_search needs a `query`".into()));
    }
    let fts: String = query
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ");
    let filter = Filter {
        limit,
        include_detail,
        include_expired,
        ..Default::default()
    };
    select_filtered(conn, &filter, now, Some(&fts))
}

/// Latest non-expired observation per `(source, subject)`.
pub fn latest(
    conn: &Connection,
    source: Option<&str>,
    subject: Option<&str>,
    limit: i64,
    now: &str,
) -> Result<Vec<Record>> {
    let limit = if limit <= 0 { 50 } else { limit.min(500) };
    let sql = format!(
        "SELECT {COLUMNS} FROM record \
         WHERE kind = 'observation' \
           AND (keep_until IS NULL OR keep_until > ?1) \
           AND (?2 IS NULL OR source = ?2) \
           AND (?3 IS NULL OR subject = ?3) \
         ORDER BY observed_at DESC, id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![now, source, subject], row_to_record)?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let rec = row?;
        let key = (rec.source.clone(), rec.subject.clone().unwrap_or_default());
        if seen.insert(key) {
            out.push(rec);
            if out.len() as i64 >= limit {
                break;
            }
        }
    }
    Ok(out)
}

/// A trace is closed when its latest row is terminal OR older than `hold_secs`.
/// Observations are not occurrences: they live until `keep_until`.
/// "Latest" is the highest id: appends are monotonic, so id order is write order.
const CLOSED_TRACE_CLAUSE: &str = "r.trace_id IS NULL OR EXISTS ( \
    SELECT 1 FROM record l \
    WHERE l.trace_id = r.trace_id \
      AND l.id = (SELECT MAX(m.id) FROM record m WHERE m.trace_id = r.trace_id) \
      AND (l.status IN ('ok','failed','skipped','resolved') \
           OR datetime(l.at) <= datetime(?1, ?2)))";

pub fn digest(conn: &Connection, limit: i64, hold_secs: i64, now: &str) -> Result<DigestReport> {
    let limit = limit.clamp(1, 200);
    let hold_mod = format!("-{hold_secs} seconds");
    let sql = format!(
        "SELECT {COLUMNS} FROM record r \
         WHERE r.digested_at IS NULL AND r.kind <> 'observation' \
           AND ({CLOSED_TRACE_CLAUSE}) \
         ORDER BY r.id LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<Record> = stmt
        .query_map(params![now, hold_mod, limit], row_to_record)?
        .collect::<rusqlite::Result<_>>()?;

    if !rows.is_empty() {
        let tx = conn.unchecked_transaction()?;
        for rec in &rows {
            tx.execute(
                "UPDATE record SET digested_at = ?2 WHERE id = ?1",
                params![rec.id, now],
            )?;
        }
        tx.commit()?;
    }

    let (held_rows, held_traces, oldest_held): (i64, i64, Option<String>) = conn.query_row(
        &format!(
            "SELECT COUNT(*), COUNT(DISTINCT r.trace_id), MIN(r.at) FROM record r \
             WHERE r.digested_at IS NULL AND r.kind <> 'observation' \
               AND NOT ({CLOSED_TRACE_CLAUSE})"
        ),
        params![now, hold_mod],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let waiting: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM record r \
             WHERE r.digested_at IS NULL AND r.kind <> 'observation' \
               AND ({CLOSED_TRACE_CLAUSE})"
        ),
        params![now, hold_mod],
        |r| r.get(0),
    )?;

    // The caller sees the rows as they looked before the stamp.
    let rows: Vec<Record> = rows
        .into_iter()
        .map(|mut r| {
            r.digested_at = Some(now.to_string());
            r
        })
        .collect();
    let consumed = rows.len();
    Ok(DigestReport {
        consumed,
        rows,
        held_rows,
        held_traces,
        oldest_held,
        waiting,
    })
}

/// Delete digested occurrences and expired observations. Dry run unless `apply`.
pub fn prune(conn: &Connection, apply: bool, now: &str) -> Result<(usize, Vec<(String, i64)>)> {
    const WHERE: &str = "(digested_at IS NOT NULL \
        OR (kind = 'observation' AND keep_until IS NOT NULL AND keep_until <= ?1))";
    let mut stmt = conn.prepare(&format!(
        "SELECT source, COUNT(*) FROM record WHERE {WHERE} GROUP BY source ORDER BY 2 DESC"
    ))?;
    let by: Vec<(String, i64)> = stmt
        .query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let total: i64 = by.iter().map(|(_, n)| *n).sum();
    if apply && total > 0 {
        conn.execute(&format!("DELETE FROM record WHERE {WHERE}"), params![now])?;
    }
    Ok((total as usize, by))
}

pub fn is_terminal(status: &str) -> bool {
    TERMINAL.contains(&status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("store");
        // Keep the tempdir alive for the test's lifetime by leaking it (test process only).
        std::mem::forget(dir);
        conn
    }

    #[test]
    fn a_summary_is_one_line_and_bounded() {
        let c = conn();
        let now = "2026-12-15 12:00:00";
        for bad in ["", "a\nb", &"x".repeat(501)] {
            let err = append(
                &c,
                &NewRecord {
                    source: "test",
                    kind: "run",
                    level: None,
                    status: None,
                    summary: bad,
                    detail: None,
                    payload: None,
                    subject: None,
                    trace_id: None,
                    dedupe_key: None,
                    actor: None,
                    promoted_to: None,
                    keep_until: None,
                },
                now,
            )
            .expect_err("refused");
            assert!(format!("{err}").contains("summary"), "{err}");
        }
    }

    #[test]
    fn dedupe_is_idempotent() {
        let c = conn();
        let now = "2026-12-15 12:00:00";
        let rec = |dedupe| NewRecord {
            source: "pr-watch",
            kind: "run",
            level: Some("info"),
            status: Some("ok"),
            summary: "checked 5 repos",
            detail: None,
            payload: None,
            subject: None,
            trace_id: None,
            dedupe_key: Some(dedupe),
            actor: Some("cline"),
            promoted_to: None,
            keep_until: None,
        };
        let (a, new_a) = append(&c, &rec("r1"), now).expect("first");
        let (b, new_b) = append(&c, &rec("r1"), now).expect("retry");
        assert!(new_a && !new_b && a == b);
    }

    #[test]
    fn observation_is_latest_and_expires() {
        let c = conn();
        observe(
            &c,
            &Observation {
                source: "deploy",
                subject: "brain/image",
                value: "dev.199",
                detail: None,
                keep_until: Some("2026-12-16 00:00:00"),
                dedupe_key: None,
                actor: Some("cline"),
            },
            "2026-12-15 12:00:00",
        )
        .unwrap();
        observe(
            &c,
            &Observation {
                source: "deploy",
                subject: "brain/image",
                value: "dev.200",
                detail: None,
                keep_until: Some("2026-12-16 00:00:00"),
                dedupe_key: None,
                actor: Some("cline"),
            },
            "2026-12-15 13:00:00",
        )
        .unwrap();
        let now = "2026-12-15 14:00:00";
        let got = latest(&c, None, Some("brain/image"), 10, now).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].summary, "dev.200");
        let later = "2026-12-16 00:00:01";
        assert!(
            latest(&c, None, None, 10, later).unwrap().is_empty(),
            "expired observations fade from latest"
        );
        let (n, _) = prune(&c, false, later).unwrap();
        assert_eq!(n, 2, "dry run counts expired observations");
        let (n, _) = prune(&c, true, later).unwrap();
        assert_eq!(n, 2);
        let left: i64 = c
            .query_row("SELECT COUNT(*) FROM record", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn digest_drains_closed_and_stale_traces_and_holds_live_ones() {
        let c = conn();
        let now = "2026-12-15 12:00:00";
        let append_trace = |trace: &str, status: &str, at: &str, summary: &str| {
            append(
                &c,
                &NewRecord {
                    source: "pr-watch",
                    kind: "run",
                    level: None,
                    status: Some(status),
                    summary,
                    detail: None,
                    payload: None,
                    subject: None,
                    trace_id: Some(trace),
                    dedupe_key: None,
                    actor: None,
                    promoted_to: None,
                    keep_until: None,
                },
                at,
            )
            .unwrap();
        };
        append_trace("closed", "ok", "2026-12-15 11:00:00", "finished trace");
        append_trace("live", "firing", now, "still running");
        append_trace("stale", "firing", "2026-12-13 00:00:00", "abandoned trace");
        // One observation must stay off the digest.
        observe(
            &c,
            &Observation {
                source: "deploy",
                subject: "brain/image",
                value: "dev.200",
                detail: None,
                keep_until: None,
                dedupe_key: None,
                actor: None,
            },
            now,
        )
        .unwrap();

        let report = digest(&c, 200, DEFAULT_HOLD_SECS, now).unwrap();
        assert_eq!(report.consumed, 2, "closed + stale drain, live is held");
        assert_eq!(report.held_rows, 1);
        assert_eq!(report.held_traces, 1);

        let (n, _) = prune(&c, true, now).unwrap();
        assert_eq!(n, 2, "only the digested occurrences are deleted");
        let summary: String = c
            .query_row(
                "SELECT summary FROM record WHERE trace_id = 'live'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(summary, "still running");
    }
}
