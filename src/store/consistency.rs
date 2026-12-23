use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::Key;
use crate::store::audience::Reader;
use crate::store::{clock, visibility};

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
    let resolver = visibility::AudienceResolver::new(reader);
    let row = visibility::AudienceRow {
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
