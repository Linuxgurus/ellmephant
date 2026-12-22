use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store::audience::Reader;
use crate::store::links::{self, Kind};
use crate::store::rel::Rel;
use crate::store::visibility::AudienceResolver;
use crate::store::{clock, guard_protected_lease, may_read_audience, may_write, project, version};

pub fn normalize_recheck(raw: &str) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    if is_iso_date(value) {
        return Ok(value.to_string());
    }
    Err(Error::Invalid(format!(
        "`{raw}` is not an ISO date or UTC timestamp. Use `YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`."
    )))
}

fn is_iso_date(value: &str) -> bool {
    let b = value.as_bytes();
    let digits = |ix: &[usize]| ix.iter().all(|&i| b[i].is_ascii_digit());
    match b.len() {
        10 => b[4] == b'-' && b[7] == b'-' && digits(&[0, 1, 2, 3, 5, 6, 8, 9]),
        19 => {
            b[4] == b'-'
                && b[7] == b'-'
                && b[10] == b' '
                && b[13] == b':'
                && b[16] == b':'
                && digits(&[0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18])
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecheckOutcome {
    pub key: String,
    pub version: i64,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recheck_by: Option<String>,
    pub last_written_by: String,
}

pub fn recheck(
    conn: &Connection,
    key: &Key,
    pen: &Pen,
    note: Option<&str>,
    next: Option<&str>,
) -> Result<RecheckOutcome> {
    let key = Key::slug(key.as_str());
    let next = match next {
        Some(raw) => {
            let value = normalize_recheck(raw)?;
            (!value.is_empty()).then_some(value)
        }
        None => None,
    };
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    may_write(&tx, &key, Some(pen))?;
    guard_protected_lease(&tx, &key, Some(pen))?;
    let id: i64 = tx
        .query_row(
            "SELECT id FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(key.to_string()))?;
    let now = clock::now(&tx)?;
    let date = &now[..10.min(now.len())];
    let note = match note.map(str::trim).filter(|s| !s.is_empty()) {
        None => format!("rechecked {date}, still true"),
        Some(text) if text.contains(date) => text.to_string(),
        Some(text) => format!("rechecked {date}: {text}"),
    };
    let version = version::snapshot(&tx, id, &key, Some(&note))?;
    tx.execute(
        "UPDATE memory
            SET recheck_by = ?2, edited_by = ?3, updated = datetime('now')
          WHERE id = ?1",
        params![id, next, pen],
    )?;
    tx.commit()?;
    Ok(RecheckOutcome {
        key: key.to_string(),
        version,
        note,
        recheck_by: next,
        last_written_by: pen.to_string(),
    })
}

pub fn superseded_by(conn: &Connection, reader: &Reader, key: &str) -> Result<Option<String>> {
    let scope = reader.scope();
    let rows = scope.query(
        conn,
        "SELECT DISTINCT m.key FROM memory_link l JOIN memory m ON m.id = l.from_id
          WHERE l.to_key = ?1 AND l.to_type = 'memory' AND l.rel = 'supersedes'
            AND ({pred}) ORDER BY m.key",
        &[rusqlite::types::Value::Text(key.to_string())],
        |r| r.get::<_, String>(0),
    )?;
    Ok((!rows.is_empty()).then(|| rows.join(",")))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub to_type: Kind,
    pub rel: Rel,
    pub asserted_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asserted_at: Option<String>,
}

fn target_of(raw: &str) -> (Kind, String) {
    let (kind, token) = links::parse_target(raw.trim());
    let key = match kind {
        Kind::Memory => Key::slug(&token).to_string(),
        Kind::Project => project::normalize_key(&token),
    };
    (kind, key)
}

fn target_visible(
    conn: &Connection,
    resolver: &AudienceResolver<'_>,
    kind: Kind,
    key: &str,
    now: &str,
) -> Result<bool> {
    match kind {
        Kind::Project => {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM project WHERE key = ?1)",
                params![key],
                |r| r.get(0),
            )?;
            Ok(exists)
        }
        Kind::Memory => resolver.allows_at(conn, key, now),
    }
}

pub fn assert_edge(conn: &Connection, from: &Key, to: &str, rel: Rel, pen: &Pen) -> Result<Edge> {
    let from = Key::slug(from.as_str());
    let (to_type, to_key) = target_of(to);
    if to_type == Kind::Memory && to_key == from.as_str() {
        return Err(Error::Invalid(
            "an edge cannot point a memory at itself".into(),
        ));
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    may_write(&tx, &from, Some(pen))?;
    guard_protected_lease(&tx, &from, Some(pen))?;
    let now = clock::now(&tx)?;
    let source: Option<(i64, Option<String>)> = tx
        .query_row(
            "SELECT id, keep_until FROM memory WHERE key = ?1",
            params![from],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((from_id, keep_until)) = source else {
        return Err(Error::NotFound(from.to_string()));
    };
    if !clock::live(keep_until.as_deref(), &now) {
        return Err(Error::NotFound(from.to_string()));
    }
    match to_type {
        Kind::Project => {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM project WHERE key = ?1)",
                params![to_key],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Error::NoProject(to_key));
            }
        }
        Kind::Memory => {
            let target: Option<(crate::names::Audience, Option<String>)> = tx
                .query_row(
                    "SELECT audience, keep_until FROM memory WHERE key = ?1",
                    params![to_key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((audience, keep_until)) = target else {
                return Err(Error::NotFound(to_key));
            };
            if !clock::live(keep_until.as_deref(), &now) {
                return Err(Error::NotFound(to_key));
            }
            if !may_read_audience(&tx, pen, &audience)? {
                return Err(Error::NotFound(to_key));
            }
        }
    }
    tx.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel, asserted_by, asserted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(from_id, to_key, rel) DO UPDATE SET
             to_type = excluded.to_type,
             asserted_by = excluded.asserted_by,
             asserted_at = excluded.asserted_at",
        params![from_id, to_key, to_type.as_str(), rel.as_str(), pen, now],
    )?;
    tx.commit()?;
    Ok(Edge {
        from: from.to_string(),
        to: to_key,
        to_type,
        rel,
        asserted_by: pen.to_string(),
        asserted_at: Some(now),
    })
}

pub fn remove_edge(conn: &Connection, from: &Key, to: &str, rel: Rel, pen: &Pen) -> Result<bool> {
    let from = Key::slug(from.as_str());
    let (to_type, to_key) = target_of(to);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    may_write(&tx, &from, Some(pen))?;
    guard_protected_lease(&tx, &from, Some(pen))?;
    let removed = tx.execute(
        "DELETE FROM memory_link
          WHERE from_id = (SELECT id FROM memory WHERE key = ?1)
            AND to_key = ?2 AND to_type = ?3 AND rel = ?4",
        params![from, to_key, to_type.as_str(), rel.as_str()],
    )?;
    tx.commit()?;
    Ok(removed > 0)
}

pub fn list_edges(
    conn: &Connection,
    reader: &Reader,
    key: Option<&str>,
    rel: Option<Rel>,
) -> Result<Vec<Edge>> {
    let scope = reader.scope();
    let resolver = AudienceResolver::new(reader);
    let now = clock::now(conn)?;
    let mut template = String::from(
        "SELECT m.key, l.to_key, l.to_type, l.rel, l.asserted_by, l.asserted_at
           FROM memory_link l JOIN memory m ON m.id = l.from_id
          WHERE ({pred})",
    );
    let mut extra: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(key) = key {
        let key = Key::slug(key).to_string();
        template.push_str(" AND (m.key = ? OR (l.to_type = 'memory' AND l.to_key = ?))");
        extra.push(key.clone().into());
        extra.push(key.into());
    }
    if let Some(rel) = rel {
        template.push_str(" AND l.rel = ?");
        extra.push(rel.as_str().to_string().into());
    }
    template.push_str(" ORDER BY m.key, l.to_key, l.to_type, l.rel");
    let rows = scope.query(conn, &template, &extra, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            Kind::from_stored(&r.get::<_, String>(2)?),
            Rel::from_stored(&r.get::<_, String>(3)?),
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for (from, to, to_type, rel, asserted_by, asserted_at) in rows {
        if to_type == Kind::Memory && !target_visible(conn, &resolver, to_type, &to, &now)? {
            continue;
        }
        out.push(Edge {
            from,
            to,
            to_type,
            rel,
            asserted_by,
            asserted_at,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct DueItem {
    pub signal: &'static str,
    pub kind: &'static str,
    pub key: String,
    pub recheck_by: String,
}

pub fn due(conn: &Connection, reader: &Reader) -> Result<Vec<DueItem>> {
    let scope = reader.scope();
    let memories = scope.query(
        conn,
        "SELECT key, recheck_by FROM memory
          WHERE ({pred}) AND recheck_by IS NOT NULL AND trim(recheck_by) <> ''
            AND recheck_by <= datetime('now')",
        &[],
        |r| {
            Ok(DueItem {
                signal: "recheck_due",
                kind: "memory",
                key: r.get(0)?,
                recheck_by: r.get(1)?,
            })
        },
    )?;
    let mut due: Vec<DueItem> = memories;
    let mut stmt = conn.prepare(
        "SELECT key, recheck_by FROM project
          WHERE recheck_by IS NOT NULL AND trim(recheck_by) <> ''
            AND recheck_by <= datetime('now')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(DueItem {
            signal: "recheck_due",
            kind: "project",
            key: r.get(0)?,
            recheck_by: r.get(1)?,
        })
    })?;
    for row in rows {
        due.push(row?);
    }
    due.sort_by(|a, b| {
        a.recheck_by
            .cmp(&b.recheck_by)
            .then_with(|| a.kind.cmp(b.kind))
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(due)
}

#[derive(Debug, Clone, Serialize)]
pub struct QueuePair {
    pub pair: [String; 2],
    pub signals: Vec<&'static str>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Queue {
    pub signals: Vec<&'static str>,
    pub pairs: Vec<QueuePair>,
    pub due: Vec<DueItem>,
}

pub fn queue(conn: &Connection, reader: &Reader) -> Result<Queue> {
    let scope = reader.scope();
    let resolver = AudienceResolver::new(reader);
    let now = clock::now(conn)?;
    let rows = scope.query(
        conn,
        "SELECT m.key, l.to_key, l.to_type, l.rel, l.asserted_by, l.asserted_at
           FROM memory_link l JOIN memory m ON m.id = l.from_id
          WHERE ({pred}) AND l.to_type = 'memory' AND l.rel IN ('supersedes', 'contradicts')
          ORDER BY m.key, l.to_key, l.rel",
        &[],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Kind::from_stored(&r.get::<_, String>(2)?),
                Rel::from_stored(&r.get::<_, String>(3)?),
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        },
    )?;
    let mut grouped: BTreeMap<[String; 2], Vec<Edge>> = BTreeMap::new();
    for (from, to, to_type, rel, asserted_by, asserted_at) in rows {
        if from == to || !target_visible(conn, &resolver, to_type, &to, &now)? {
            continue;
        }
        let pair = if from <= to {
            [from.clone(), to.clone()]
        } else {
            [to.clone(), from.clone()]
        };
        grouped.entry(pair).or_default().push(Edge {
            from,
            to,
            to_type,
            rel,
            asserted_by,
            asserted_at,
        });
    }
    let mut pairs = Vec::with_capacity(grouped.len());
    let mut present = BTreeSet::new();
    for (pair, mut edges) in grouped {
        edges.sort_by(|a, b| {
            a.from
                .cmp(&b.from)
                .then_with(|| a.to.cmp(&b.to))
                .then_with(|| a.rel.cmp(&b.rel))
        });
        let mut signal_set = BTreeSet::new();
        for edge in &edges {
            signal_set.insert(edge.rel.as_str());
        }
        let signals: Vec<&'static str> = signal_set.into_iter().collect();
        for signal in &signals {
            present.insert(*signal);
        }
        pairs.push(QueuePair {
            pair,
            signals,
            edges,
        });
    }
    let due = due(conn, reader)?;
    let mut signals: Vec<&'static str> = present.into_iter().collect();
    if !due.is_empty() {
        signals.push("recheck_due");
    }
    Ok(Queue {
        signals,
        pairs,
        due,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffLine {
    pub op: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrentState {
    pub title: String,
    pub body: String,
    pub updated: String,
    pub version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_written_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recheck_by: Option<String>,
    pub recheck_due: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VersionState {
    pub n: i64,
    pub written_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_written_by: Option<String>,
    pub title: String,
    pub body: String,
    pub diff: Vec<DiffLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StateVsRecord {
    pub key: String,
    pub current: CurrentState,
    pub versions: Vec<VersionState>,
}

fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut out = Vec::new();
    for line in &old_lines[..prefix] {
        out.push(DiffLine {
            op: " ",
            text: (*line).to_string(),
        });
    }
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        out.push(DiffLine {
            op: "-",
            text: (*line).to_string(),
        });
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        out.push(DiffLine {
            op: "+",
            text: (*line).to_string(),
        });
    }
    for line in &new_lines[new_lines.len() - suffix..] {
        out.push(DiffLine {
            op: " ",
            text: (*line).to_string(),
        });
    }
    out
}

pub fn state_vs_record(
    conn: &Connection,
    reader: &Reader,
    key: &Key,
    limit: usize,
) -> Result<StateVsRecord> {
    let key = Key::slug(key.as_str());
    let Some(mem) = crate::store::get(conn, &key)? else {
        return Err(Error::NotFound(key.to_string()));
    };
    let now = clock::now(conn)?;
    let resolver = AudienceResolver::new(reader);
    let row = crate::store::visibility::AudienceRow {
        audience: mem.audience.clone(),
        keep_until: mem.keep_until.clone(),
    };
    if !resolver.sees(&row, &now) {
        return Err(Error::NotFound(key.to_string()));
    }
    let current = CurrentState {
        title: mem.title.clone(),
        body: mem.body.clone(),
        updated: mem.updated.clone(),
        version: mem.version.unwrap_or(1),
        last_written_by: mem
            .edited_by
            .as_ref()
            .or(mem.asserted_by.as_ref())
            .map(ToString::to_string),
        recheck_by: mem.recheck_by.clone(),
        recheck_due: mem.recheck_due,
    };
    let mut stmt = conn.prepare(
        "SELECT v.n, v.written_at, v.note, v.content, p.name
           FROM memory_version v
           LEFT JOIN pen p ON p.id = v.edited_by
          WHERE v.type = 'memory' AND v.key = ?1
          ORDER BY v.n DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![key, limit as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut versions = Vec::new();
    for row in rows {
        let (n, written_at, note, content, editor) = row?;
        let snapshot: serde_json::Value = serde_json::from_str(&content)?;
        let title = snapshot
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let body = snapshot
            .get("body")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let last_written_by = editor.or_else(|| {
            snapshot
                .get("last_written_by")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
        let diff = line_diff(&body, &mem.body);
        versions.push(VersionState {
            n,
            written_at,
            note,
            last_written_by,
            title,
            body,
            diff,
        });
    }
    Ok(StateVsRecord {
        key: key.to_string(),
        current,
        versions,
    })
}
