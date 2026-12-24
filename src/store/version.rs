use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::names::Pen;
use crate::store::links::Kind;
use crate::store::tags as tag_codec;

pub const MEMORY: &str = "memory";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub n: i64,
    pub written_at: String,
    pub encoding: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
    pub bytes: i64,
}

type SnapshotRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

pub(crate) fn snapshot(
    tx: &Connection,
    kind: Kind,
    id: i64,
    key: &str,
    note: Option<&str>,
) -> Result<i64> {
    let (content, fts_body, edited_by) = match kind {
        Kind::Memory => memory_snapshot(tx, id)?,
        Kind::Project => project_snapshot(tx, key)?,
    };
    let n: i64 = tx.query_row(
        "SELECT COALESCE(MAX(n), 0) + 1 FROM memory_version WHERE type = ?1 AND key = ?2",
        params![kind.as_str(), key],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO memory_version (type, key, n, encoding, note, content, edited_by)
         VALUES (?1, ?2, ?3, 'json', ?4, ?5, ?6)",
        params![kind.as_str(), key, n, note, content, edited_by],
    )?;
    if history_fts_ready(tx) {
        tx.execute(
            "INSERT INTO history_fts (body, key, n, type) VALUES (?1, ?2, ?3, ?4)",
            params![fts_body, key, n, kind.as_str()],
        )?;
    }
    Ok(n)
}

fn memory_snapshot(tx: &Connection, id: i64) -> Result<(String, String, Option<i64>)> {
    let (
        k,
        title,
        body,
        tags,
        source,
        created,
        updated,
        audience,
        keep_until,
        last_written_by,
    ): SnapshotRow = tx.query_row(
        "SELECT key, title, body, tags, source, created, updated, audience, keep_until, edited_by FROM memory WHERE id = ?1",
        params![id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        },
    )?;
    let content = serde_json::json!({
        "key": k,
        "title": title,
        "body": body,
        "tags": tags.split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>(),
        "source": source,
        "created": created,
        "updated": updated,
        "audience": audience,
        "keep_until": keep_until,
        "last_written_by": last_written_by,
    })
    .to_string();
    let edited_by = pen_id_by_name(tx, last_written_by.as_deref())?;
    Ok((content, body, edited_by))
}

type ProjectSnapshotRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

fn project_snapshot(tx: &Connection, key: &str) -> Result<(String, String, Option<i64>)> {
    let (
        k,
        title,
        goal,
        state,
        status,
        owner,
        tags,
        preload,
        created,
        updated,
        start_date,
        end_date,
        asserted_by,
        last_written_by,
    ): ProjectSnapshotRow = tx.query_row(
        "SELECT key, title, goal, state, status, owner, tags, mem_preload, created, updated, \
                start_date, end_date, asserted_by, last_written_by FROM project WHERE key = ?1",
        params![key],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
                r.get(12)?,
                r.get(13)?,
            ))
        },
    )?;
    let content = serde_json::json!({
        "key": k,
        "title": title,
        "goal": goal,
        "state": state,
        "status": status,
        "owner": owner.split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>(),
        "tags": tag_codec::decode(&tags),
        "preload": preload.split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>(),
        "created": created,
        "updated": updated,
        "start_date": start_date,
        "end_date": end_date,
        "asserted_by": asserted_by,
        "last_written_by": last_written_by,
    })
    .to_string();
    let body = crate::embed::projection::project_document(&title, &goal, &state);
    let editor = last_written_by.as_deref().or(asserted_by.as_deref());
    let edited_by = pen_id_by_name(tx, editor)?;
    Ok((content, body, edited_by))
}

fn pen_id_by_name(tx: &Connection, name: Option<&str>) -> Result<Option<i64>> {
    let Some(name) = name else {
        return Ok(None);
    };
    Ok(tx
        .query_row(
            "SELECT id FROM pen WHERE lower(name) = lower(?1)",
            params![name],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn history(conn: &Connection, kind: Kind, key: &str) -> Result<Vec<Version>> {
    let mut stmt = conn.prepare(
        "SELECT n, written_at, encoding, note, length(content)
           FROM memory_version
          WHERE type = ?1 AND key = ?2
          ORDER BY n",
    )?;
    let rows = stmt.query_map(params![kind.as_str(), key], |r| {
        Ok(Version {
            n: r.get(0)?,
            written_at: r.get(1)?,
            encoding: r.get(2)?,
            note: r.get(3)?,
            bytes: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn history_fts_ready(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'history_fts'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

pub fn read(conn: &Connection, kind: Kind, key: &str, n: i64) -> Result<Option<serde_json::Value>> {
    let found: Option<String> = conn
        .query_row(
            "SELECT content FROM memory_version WHERE type = ?1 AND key = ?2 AND n = ?3",
            params![kind.as_str(), key, n],
            |r| r.get(0),
        )
        .optional()?;
    match found {
        Some(c) => Ok(Some(serde_json::from_str(&c)?)),
        None => Ok(None),
    }
}

pub fn count(conn: &Connection) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT count(*), COALESCE(sum(length(content)), 0) FROM memory_version",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// The history of the rows in `scope`: count and content bytes, joined to the visible memory.
pub fn count_seen(
    conn: &Connection,
    kind: Kind,
    scope: &crate::store::audience::Scope,
) -> Result<(i64, i64)> {
    match kind {
        Kind::Memory => scope.row(
            conn,
            "SELECT count(*), COALESCE(sum(length(v.content)), 0) FROM memory_version v \
               JOIN memory m ON m.key = v.key AND v.type = 'memory' WHERE {pred}",
            |r| Ok((r.get(0)?, r.get(1)?)),
        ),
        Kind::Project => conn
            .query_row(
                "SELECT count(*), COALESCE(sum(length(content)), 0) FROM memory_version \
                  WHERE type = 'project'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(Error::from),
    }
}

pub fn read_latest(conn: &Connection, kind: Kind, key: &str) -> Result<Option<serde_json::Value>> {
    let found: Option<String> = conn
        .query_row(
            "SELECT content FROM memory_version WHERE type = ?1 AND key = ?2 \
              ORDER BY n DESC LIMIT 1",
            params![kind.as_str(), key],
            |r| r.get(0),
        )
        .optional()?;
    match found {
        Some(text) => Ok(Some(serde_json::from_str(&text)?)),
        None => Ok(None),
    }
}

pub fn count_for(conn: &Connection, kind: Kind, key: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM memory_version WHERE type = ?1 AND key = ?2",
        params![kind.as_str(), key],
        |r| r.get(0),
    )?)
}

pub fn erase(conn: &Connection, kind: Kind, key: &str) -> Result<usize> {
    if history_fts_ready(conn) {
        conn.execute(
            "DELETE FROM history_fts WHERE type = ?1 AND key = ?2",
            params![kind.as_str(), key],
        )?;
    }
    Ok(conn.execute(
        "DELETE FROM memory_version WHERE type = ?1 AND key = ?2",
        params![kind.as_str(), key],
    )?)
}

pub fn orphan_keys(conn: &Connection, kind: Kind) -> Result<Vec<String>> {
    let sql = match kind {
        Kind::Memory => {
            "SELECT v.key FROM memory_version v \
               LEFT JOIN memory m ON m.key = v.key \
              WHERE v.type = ?1 AND m.id IS NULL \
              GROUP BY v.key ORDER BY v.key"
        }
        Kind::Project => {
            "SELECT v.key FROM memory_version v \
               LEFT JOIN project p ON p.key = v.key \
              WHERE v.type = ?1 AND p.key IS NULL \
              GROUP BY v.key ORDER BY v.key"
        }
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![kind.as_str()], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn erase_orphans(conn: &Connection, kind: Kind) -> Result<(usize, usize)> {
    let keys = orphan_keys(conn, kind)?;
    if keys.is_empty() {
        return Ok((0, 0));
    }
    let tx = conn.unchecked_transaction()?;
    let mut versions = 0usize;
    for k in &keys {
        versions += erase(&tx, kind, k)?;
    }
    tx.commit()?;
    Ok((keys.len(), versions))
}

pub const DEFAULT_KEEP: usize = crate::config::DEFAULT_HISTORY_KEEP;

pub fn fts_count(conn: &Connection) -> Result<(i64, i64)> {
    if !history_fts_ready(conn) {
        return Ok((0, 0));
    }
    Ok(conn.query_row(
        "SELECT count(*), COALESCE(sum(length(body)), 0) FROM history_fts",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

pub fn compact(conn: &Connection) -> Result<()> {
    if history_fts_ready(conn) {
        conn.execute(
            "INSERT INTO history_fts(history_fts) VALUES('optimize')",
            [],
        )?;
    }
    Ok(())
}

fn ensure_keep(keep: usize) -> Result<()> {
    if keep == 0 {
        return Err(crate::error::Error::Invalid(
            "keep must be at least 1: the newest version is the only state an orphaned key has"
                .into(),
        ));
    }
    Ok(())
}

fn delete_beyond(tx: &Connection, kind: Kind, key: &str, keep: usize) -> Result<(bool, usize)> {
    let ns: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT n FROM memory_version WHERE type = ?1 AND key = ?2 ORDER BY n DESC")?;
        let rows = stmt.query_map(params![kind.as_str(), key], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if ns.len() <= keep {
        return Ok((false, 0));
    }
    let mut erased = 0usize;
    for n in &ns[keep..] {
        if history_fts_ready(tx) {
            tx.execute(
                "DELETE FROM history_fts WHERE type = ?1 AND key = ?2 AND n = ?3",
                params![kind.as_str(), key, n],
            )?;
        }
        erased += tx.execute(
            "DELETE FROM memory_version WHERE type = ?1 AND key = ?2 AND n = ?3",
            params![kind.as_str(), key, n],
        )?;
    }
    Ok((true, erased))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionRefusal {
    pub key: String,
    pub owner: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Retention {
    pub keep: usize,
    pub keys_pruned: usize,
    pub versions_erased: usize,
    pub bytes_erased: i64,
    pub versions_remaining: i64,
    pub refused: Vec<RetentionRefusal>,
}

fn owner_name(conn: &Connection, key: &str) -> Result<Option<String>> {
    let owner: Option<Option<String>> = conn
        .query_row(
            "SELECT (SELECT name FROM pen WHERE id = memory.owner) FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(owner.flatten())
}

pub fn erase_older_than(
    conn: &Connection,
    keep: usize,
    acted_by: Option<&Pen>,
) -> Result<Retention> {
    prune(conn, keep, Some(acted_by))
}

pub fn sweep(conn: &Connection, keep: usize) -> Result<Retention> {
    prune(conn, keep, None)
}

fn prune(conn: &Connection, keep: usize, authority: Option<Option<&Pen>>) -> Result<Retention> {
    ensure_keep(keep)?;
    let (_, before_bytes) = count(conn)?;
    let keys: Vec<(Kind, String)> = {
        let mut stmt =
            conn.prepare("SELECT DISTINCT type, key FROM memory_version ORDER BY type, key")?;
        let rows = stmt.query_map([], |r| {
            Ok((Kind::from_stored(&r.get::<_, String>(0)?), r.get(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let tx = conn.unchecked_transaction()?;
    let mut keys_pruned = 0usize;
    let mut versions_erased = 0usize;
    let mut refused = Vec::new();
    for (kind, key) in keys {
        if kind == Kind::Memory
            && let Some(acted_by) = authority
        {
            let live: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory WHERE key = ?1)",
                params![&key],
                |r| r.get::<_, i64>(0),
            )? != 0;
            if live {
                let check = super::may_write(&tx, &key, acted_by)
                    .and_then(|()| super::guard_protected_lease(&tx, &key, acted_by));
                if let Err(e) = check {
                    refused.push(RetentionRefusal {
                        owner: owner_name(&tx, &key)?,
                        key,
                        reason: e.to_string(),
                    });
                    continue;
                }
            }
        }
        let (pruned, erased) = delete_beyond(&tx, kind, &key, keep)?;
        if pruned {
            keys_pruned += 1;
            versions_erased += erased;
        }
    }
    tx.commit()?;
    let (rows_after, bytes_after) = count(conn)?;
    if versions_erased > 0 {
        compact(conn)?;
    }
    Ok(Retention {
        keep,
        keys_pruned,
        versions_erased,
        bytes_erased: before_bytes - bytes_after,
        versions_remaining: rows_after,
        refused,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryIndex {
    pub key: crate::names::Key,
    pub versions: i64,
    pub last_written: String,
    pub orphan: bool,
}

pub fn index(conn: &Connection, kind: Kind) -> Result<Vec<HistoryIndex>> {
    let sql = match kind {
        Kind::Memory => {
            "SELECT v.key, count(*) AS versions, max(v.written_at) AS last_written,
                    (m.id IS NULL) AS orphan
               FROM memory_version v
               LEFT JOIN memory m ON m.key = v.key
              WHERE v.type = ?1
              GROUP BY v.key
              ORDER BY v.key"
        }
        Kind::Project => {
            "SELECT v.key, count(*) AS versions, max(v.written_at) AS last_written,
                    (p.key IS NULL) AS orphan
               FROM memory_version v
               LEFT JOIN project p ON p.key = v.key
              WHERE v.type = ?1
              GROUP BY v.key
              ORDER BY v.key"
        }
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![kind.as_str()], |r| {
        Ok(HistoryIndex {
            key: r.get(0)?,
            versions: r.get(1)?,
            last_written: r.get(2)?,
            orphan: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryMatch {
    pub key: String,
    pub n: i64,
    pub written_at: String,
    pub orphan: bool,
    pub snippet: String,
}

fn terms(phrase: &str) -> Result<String> {
    let parts: Vec<String> = phrase
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(crate::error::Error::Invalid(
            "the phrase has no searchable terms".into(),
        ));
    }
    if let Some(short) = parts.iter().find(|t| t.len() < 2) {
        return Err(crate::error::Error::Invalid(format!(
            "`{short}` is a single character: a one-letter term is not a word search. Use a longer \
             fragment, or `pattern` over `memory_search` for a literal substring."
        )));
    }
    Ok(parts
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" AND "))
}

pub fn search(
    conn: &Connection,
    kind: Kind,
    phrase: &str,
    limit: usize,
) -> Result<Vec<HistoryMatch>> {
    search_visible(conn, kind, phrase, limit, |_| true)
}

pub fn search_visible<F>(
    conn: &Connection,
    kind: Kind,
    phrase: &str,
    limit: usize,
    visible: F,
) -> Result<Vec<HistoryMatch>>
where
    F: Fn(&str) -> bool,
{
    let expr = terms(phrase)?;
    let sql = match kind {
        Kind::Memory => {
            "SELECT h.key, h.n, v.written_at, (m.id IS NULL) AS orphan,
                    snippet(history_fts, 0, '[', ']', '…', 12)
               FROM history_fts h
               JOIN memory_version v ON v.key = h.key AND v.n = h.n AND v.type = h.type
               LEFT JOIN memory m ON m.key = h.key
              WHERE h.type = ?1 AND history_fts MATCH ?2
              ORDER BY rank"
        }
        Kind::Project => {
            "SELECT h.key, h.n, v.written_at, (p.key IS NULL) AS orphan,
                    snippet(history_fts, 0, '[', ']', '…', 12)
               FROM history_fts h
               JOIN memory_version v ON v.key = h.key AND v.n = h.n AND v.type = h.type
               LEFT JOIN project p ON p.key = h.key
              WHERE h.type = ?1 AND history_fts MATCH ?2
              ORDER BY rank"
        }
    };
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params![kind.as_str(), expr])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let hit = HistoryMatch {
            key: r.get(0)?,
            n: r.get(1)?,
            written_at: r.get(2)?,
            orphan: r.get(3)?,
            snippet: r.get(4)?,
        };
        if visible(&hit.key) {
            out.push(hit);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
