use std::collections::{BTreeMap, HashSet};

use regex::Captures;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::Audience;
use crate::store::links::{Kind, LINK_RE, extract_links, parse_target, spans};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Allusion {
    pub from_key: String,
    pub to_key: String,
    pub from_audience: String,
    pub to_audience: String,
}

pub fn allusion_violations(
    conn: &Connection,
    key: &str,
    audience: &Audience,
    body: &str,
) -> Result<Vec<Allusion>> {
    let mut out = Vec::new();
    for (kind, target) in extract_links(body) {
        if kind != Kind::Memory || target == key {
            continue;
        }
        let target_audience: Option<Audience> = conn
            .query_row(
                "SELECT audience FROM memory WHERE key = ?1",
                params![target],
                |r| r.get(0),
            )
            .optional()?;
        let Some(target_audience) = target_audience else {
            continue;
        };
        if !crate::store::audience::subset(conn, audience, &target_audience)? {
            out.push(Allusion {
                from_key: key.to_string(),
                to_key: target,
                from_audience: audience.as_str().to_string(),
                to_audience: target_audience.as_str().to_string(),
            });
        }
    }
    Ok(out)
}

pub(in crate::store) fn guard_allusion(
    conn: &Connection,
    key: &str,
    audience: &Audience,
    body: &str,
    existing: Option<(&Audience, &str)>,
) -> Result<()> {
    let violations = allusion_violations(conn, key, audience, body)?;
    if violations.is_empty() {
        return Ok(());
    }
    let grandfathered: HashSet<String> = match existing {
        Some((old_audience, old_body)) => allusion_violations(conn, key, old_audience, old_body)?
            .into_iter()
            .map(|v| v.to_key)
            .collect(),
        None => HashSet::new(),
    };
    let new: Vec<Allusion> = violations
        .into_iter()
        .filter(|v| !grandfathered.contains(&v.to_key))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    Err(Error::Invalid(allusion_refusal(&new)))
}

fn allusion_refusal(violations: &[Allusion]) -> String {
    let mut out = String::from(
        "the allusion rule refuses this write: a note may name only a note at least as visible to \
         its readers, because its readers must all be allowed to know the target exists.\n",
    );
    for v in violations {
        out.push_str(&format!(
            "- `{}` (audience `{}`) names `{}` (audience `{}`); the referrer's audience is not \
             contained in the target's.\n",
            v.from_key, v.from_audience, v.to_key, v.to_audience
        ));
    }
    out.push_str(
        "Remove the `[[key]]` token from the body, widen the target's audience to include every \
         reader of the referrer, or narrow the referrer's audience. Existing rows with withheld \
         edges are listed by `ellmephant doctor` and repaired with `ellmephant repair --apply`.",
    );
    out
}

pub fn remove_links(body: &str, targets: &HashSet<String>) -> (String, usize) {
    let removed = std::cell::Cell::new(0usize);
    let rewritten = spans(body)
        .into_iter()
        .map(|(is_code, segment)| {
            if is_code {
                segment.to_string()
            } else {
                LINK_RE
                    .replace_all(segment, |caps: &Captures| {
                        let (kind, key) = parse_target(&caps[1]);
                        if kind == Kind::Memory && targets.contains(&key) {
                            removed.set(removed.get() + 1);
                            String::new()
                        } else {
                            caps[0].to_string()
                        }
                    })
                    .into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`");
    (rewritten, removed.get())
}

pub(in crate::store) fn withheld_rows(
    conn: &Connection,
) -> Result<Vec<(String, Kind, String, Kind)>> {
    let candidates: Vec<(String, String, String, Audience, Audience)> = {
        let mut stmt = conn.prepare(
            "SELECT l.to_key, l.to_type, m.key, m.audience, t.audience
               FROM memory_link l
               JOIN memory m ON m.id = l.from_id
               JOIN memory t ON t.key = l.to_key
              WHERE l.to_type = 'memory'
              ORDER BY l.to_key, m.key",
        )?;
        let mapped = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut out = Vec::new();
    for (to_key, to_type, from_key, from_audience, to_audience) in candidates {
        if !crate::store::audience::subset(conn, &from_audience, &to_audience)? {
            out.push((to_key, Kind::from_stored(&to_type), from_key, Kind::Memory));
        }
    }
    let project_candidates: Vec<(String, String, String, Audience)> = {
        let mut stmt = conn.prepare(
            "SELECT l.to_key, l.to_type, l.project_key, t.audience
               FROM project_link l
               JOIN project p ON p.key = l.project_key
               JOIN memory t ON t.key = l.to_key
              WHERE l.to_type = 'memory'
              ORDER BY l.to_key, l.project_key",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let public = Audience::public();
    for (to_key, to_type, from_key, to_audience) in project_candidates {
        if !crate::store::audience::subset(conn, &public, &to_audience)? {
            out.push((to_key, Kind::from_stored(&to_type), from_key, Kind::Project));
        }
    }
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    Ok(out)
}

fn scrub_versions(tx: &Connection, key: &str, targets: &HashSet<String>) -> Result<()> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT n, content FROM memory_version WHERE type = 'memory' AND key = ?1 ORDER BY n",
        )?;
        let mapped = stmt.query_map(params![key], |r| Ok((r.get(0)?, r.get(1)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let has_fts: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'history_fts')",
        [],
        |r| r.get(0),
    )?;
    for (n, content) in rows {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        let Some(body) = value.get("body").and_then(|v| v.as_str()) else {
            continue;
        };
        let (next, removed) = remove_links(body, targets);
        if removed == 0 {
            continue;
        }
        if let Some(object) = value.as_object_mut() {
            object.insert("body".into(), serde_json::Value::String(next.clone()));
        }
        tx.execute(
            "UPDATE memory_version SET content = ?3
              WHERE type = 'memory' AND key = ?1 AND n = ?2",
            params![key, n, serde_json::to_string(&value)?],
        )?;
        if has_fts {
            tx.execute(
                "DELETE FROM history_fts WHERE type = 'memory' AND key = ?1 AND n = ?2",
                params![key, n],
            )?;
            tx.execute(
                "INSERT INTO history_fts (body, key, n, type) VALUES (?1, ?2, ?3, 'memory')",
                params![next, key, n],
            )?;
        }
    }
    Ok(())
}

fn scrub_project_versions(tx: &Connection, key: &str, targets: &HashSet<String>) -> Result<()> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT n, content FROM memory_version WHERE type = 'project' AND key = ?1 ORDER BY n",
        )?;
        let mapped = stmt.query_map(params![key], |r| Ok((r.get(0)?, r.get(1)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let has_fts: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'history_fts')",
        [],
        |r| r.get(0),
    )?;
    for (n, content) in rows {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        let Some(state) = value.get("state").and_then(|v| v.as_str()) else {
            continue;
        };
        let (next, removed) = remove_links(state, targets);
        if removed == 0 {
            continue;
        }
        if let Some(object) = value.as_object_mut() {
            object.insert("state".into(), serde_json::Value::String(next.clone()));
        }
        tx.execute(
            "UPDATE memory_version SET content = ?3
              WHERE type = 'project' AND key = ?1 AND n = ?2",
            params![key, n, serde_json::to_string(&value)?],
        )?;
        if has_fts {
            let title = value.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let goal = value.get("goal").and_then(|v| v.as_str()).unwrap_or("");
            let fts = crate::embed::projection::project_document(title, goal, &next);
            tx.execute(
                "DELETE FROM history_fts WHERE type = 'project' AND key = ?1 AND n = ?2",
                params![key, n],
            )?;
            tx.execute(
                "INSERT INTO history_fts (body, key, n, type) VALUES (?1, ?2, ?3, 'project')",
                params![fts, key, n],
            )?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repair {
    pub rows: usize,
    pub tokens: usize,
    pub remaining: usize,
}

pub fn repair_withheld(conn: &Connection) -> Result<Repair> {
    let withheld = withheld_rows(conn)?;
    if withheld.is_empty() {
        return Ok(Repair {
            rows: 0,
            tokens: 0,
            remaining: 0,
        });
    }
    let mut memory_by_from: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    let mut project_by_from: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for (to_key, _, from_key, from_type) in withheld {
        match from_type {
            Kind::Memory => memory_by_from.entry(from_key).or_default().insert(to_key),
            Kind::Project => project_by_from.entry(from_key).or_default().insert(to_key),
        };
    }
    let tx = conn.unchecked_transaction()?;
    let mut rows = 0;
    let mut tokens = 0;
    for (from_key, targets) in memory_by_from {
        let row: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT id, title, body FROM memory WHERE key = ?1",
                params![from_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((id, title, body)) = row else {
            continue;
        };
        let (next, removed) = remove_links(&body, &targets);
        if removed == 0 {
            crate::store::write_links(&tx, id, &from_key, &body)?;
            continue;
        }
        crate::store::version::snapshot(
            &tx,
            Kind::Memory,
            id,
            &from_key,
            Some("allusion repair: removed withheld link tokens"),
        )?;
        scrub_versions(&tx, &from_key, &targets)?;
        tx.execute(
            "UPDATE memory SET body = ?2, updated = datetime('now') WHERE id = ?1",
            params![id, next],
        )?;
        crate::store::write_links(&tx, id, &from_key, &next)?;
        crate::store::encode::enqueue_memory(
            &tx,
            &from_key,
            &title,
            &next,
            crate::store::encode::PRIORITY_LIVE,
        )?;
        rows += 1;
        tokens += removed;
    }
    for (from_key, targets) in project_by_from {
        let Some(mut project) = crate::store::project::get(&tx, &from_key)? else {
            continue;
        };
        let (next, removed) = remove_links(&project.state, &targets);
        if removed == 0 {
            crate::store::project::write_links(&tx, &from_key, &project.state)?;
            continue;
        }
        project.state = next;
        project.updated.clear();
        crate::store::project::upsert_in_tx(
            &tx,
            &project,
            None,
            None,
            Some("allusion repair: removed withheld link tokens"),
        )?;
        scrub_project_versions(&tx, &from_key, &targets)?;
        rows += 1;
        tokens += removed;
    }
    tx.commit()?;
    let remaining = withheld_rows(conn)?.len();
    Ok(Repair {
        rows,
        tokens,
        remaining,
    })
}
