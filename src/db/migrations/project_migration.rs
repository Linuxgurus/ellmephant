use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, Transaction, params};

use crate::error::Result;
use crate::store::links::Kind;
use crate::store::{encode, tags, version};

static PRJ_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[prj:([a-z0-9-]+)\]\]").expect("prj link regex is valid"));

const META_KEY: &str = "migration.0076.project_keys";
const DANGLING_KEY: &str = "migration.0076.dangling_project_tokens";

struct ProjectRow {
    key: String,
    title: String,
    goal: String,
    state: String,
    status: String,
    tags: String,
    created: String,
    updated: String,
    start_date: String,
    end_date: String,
    asserted_by: Option<String>,
    last_written_by: Option<String>,
}

fn spans(s: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut start = 0;
    for (i, ch) in s.char_indices() {
        if ch == '`' {
            out.push((in_code, &s[start..i]));
            in_code = !in_code;
            start = i + 1;
        }
    }
    out.push((in_code, &s[start..]));
    out
}

fn rewrite_prj_tokens(
    body: &str,
    map: &HashMap<String, String>,
    dangling: &mut BTreeSet<String>,
) -> (String, bool) {
    let mut changed = false;
    let rewritten = spans(body)
        .into_iter()
        .map(|(is_code, segment)| {
            if is_code {
                segment.to_string()
            } else {
                PRJ_LINK_RE
                    .replace_all(segment, |caps: &regex::Captures| {
                        let old = &caps[1];
                        if let Some(new) = map.get(old) {
                            changed = true;
                            format!("[[{new}]]")
                        } else {
                            dangling.insert(old.to_string());
                            caps[0].to_string()
                        }
                    })
                    .into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`");
    (rewritten, changed)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        params![name],
        |r| r.get(0),
    )?)
}

fn project_rows(conn: &Connection) -> Result<Vec<ProjectRow>> {
    let mut stmt = conn.prepare(
        "SELECT key, title, goal, state, status, tags, created, updated,
                start_date, end_date, asserted_by, last_written_by
           FROM project ORDER BY key",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ProjectRow {
            key: r.get(0)?,
            title: r.get(1)?,
            goal: r.get(2)?,
            state: r.get(3)?,
            status: r.get(4)?,
            tags: r.get(5)?,
            created: r.get(6)?,
            updated: r.get(7)?,
            start_date: r.get(8)?,
            end_date: r.get(9)?,
            asserted_by: r.get(10)?,
            last_written_by: r.get(11)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn memory_key_map(conn: &Connection, projects: &[ProjectRow]) -> Result<HashMap<String, String>> {
    let mut used: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT key FROM memory")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()?
    };
    let mut map = HashMap::new();
    for project in projects {
        let old = project.key.as_str();
        let mut new_key = old.to_string();
        if used.contains(&new_key) {
            let base = format!("{old}-project");
            new_key = base.clone();
            let mut n = 2;
            while used.contains(&new_key) {
                new_key = format!("{base}-{n}");
                n += 1;
            }
        }
        used.insert(new_key.clone());
        map.insert(old.to_string(), new_key);
    }
    Ok(map)
}

fn insert_project_memory(tx: &Connection, project: &ProjectRow, new_key: &str) -> Result<i64> {
    let fields = crate::store::project_memory::Fields {
        goal: project.goal.clone(),
        state: project.state.clone(),
        start_date: project.start_date.clone(),
        end_date: project.end_date.clone(),
    };
    let body = crate::store::project_memory::render_body(&fields);
    let old_member_tag = format!("prj:{}", project.key);
    let new_member_tag = format!("prj:{new_key}");
    let mut doc_tags: Vec<String> = tags::decode(&project.tags)
        .into_iter()
        .filter(|tag| tag != &old_member_tag && tag != &new_member_tag)
        .collect();
    doc_tags.push(crate::store::project_memory::PROJECT_TAG.to_string());
    doc_tags.push(format!(
        "{}{}",
        crate::store::project_memory::STATUS_PREFIX,
        if project.status.trim().is_empty() {
            "todo"
        } else {
            project.status.trim()
        }
    ));
    let asserted_by = project
        .asserted_by
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("anonymous");
    let edited_by = project
        .last_written_by
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(asserted_by);
    tx.execute(
        "INSERT INTO memory (key, title, body, tags, source, created, updated, asserted_by, origin,
                             edited_by, keep_until, from_record)
         VALUES (?1, ?2, ?3, ?4, 'migration:0076',
                 COALESCE(NULLIF(?5, ''), datetime('now')),
                 COALESCE(NULLIF(?6, ''), datetime('now')),
                 ?7, NULL, ?8, NULL, NULL)",
        params![
            new_key,
            project.title,
            body,
            tags::encode(&doc_tags),
            project.created,
            project.updated,
            asserted_by,
            edited_by,
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

fn rewrite_memory_bodies(
    tx: &Connection,
    map: &HashMap<String, String>,
    new_ids: &HashSet<i64>,
) -> Result<BTreeSet<String>> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare("SELECT id, key, body FROM memory ORDER BY id")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut dangling = BTreeSet::new();
    for (id, key, body) in rows {
        let (next, changed) = rewrite_prj_tokens(&body, map, &mut dangling);
        if !changed {
            continue;
        }
        if !new_ids.contains(&id) {
            version::snapshot(
                tx,
                Kind::Memory,
                id,
                &key,
                Some("migration 0076: prj links"),
            )?;
        }
        tx.execute(
            "UPDATE memory SET body = ?2 WHERE id = ?1",
            params![id, next],
        )?;
    }
    Ok(dangling)
}

fn rewrite_member_tags(tx: &Connection, map: &HashMap<String, String>) -> Result<()> {
    let remapped: HashMap<String, String> = map
        .iter()
        .filter(|(old, new)| old != new)
        .map(|(old, new)| (format!("prj:{old}"), format!("prj:{new}")))
        .collect();
    if remapped.is_empty() {
        return Ok(());
    }
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare("SELECT id, key, tags FROM memory ORDER BY id")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, key, raw) in rows {
        let mut decoded = tags::decode(&raw);
        let mut changed = false;
        for tag in &mut decoded {
            if let Some(new) = remapped.get(tag) {
                *tag = new.clone();
                changed = true;
            }
        }
        if changed {
            version::snapshot(
                tx,
                Kind::Memory,
                id,
                &key,
                Some("migration 0076: prj member tag remap"),
            )?;
            tx.execute(
                "UPDATE memory SET tags = ?2, updated = datetime('now') WHERE id = ?1",
                params![id, tags::encode(&decoded)],
            )?;
        }
    }
    Ok(())
}

fn convert_memory_links(tx: &Connection, map: &HashMap<String, String>) -> Result<()> {
    let rows: Vec<(i64, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT from_id, to_key, to_type, rel FROM memory_link WHERE to_type = 'project'",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.execute("DELETE FROM memory_link WHERE to_type = 'project'", [])?;
    for (from_id, to_key, _, rel) in rows {
        let target = map.get(&to_key).cloned().unwrap_or(to_key);
        tx.execute(
            "INSERT OR IGNORE INTO memory_link (from_id, to_key, to_type, rel) VALUES (?1, ?2, 'memory', ?3)",
            params![from_id, target, rel],
        )?;
    }
    Ok(())
}

fn convert_project_links(
    tx: &Connection,
    map: &HashMap<String, String>,
    migrated: &HashMap<String, i64>,
) -> Result<()> {
    if !table_exists(tx, "project_link")? {
        return Ok(());
    }
    let rows: Vec<(String, String, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT project_key, to_key, to_type, rel FROM project_link ORDER BY project_key, to_key")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (project_key, to_key, to_type, rel) in rows {
        let Some(&from_id) = migrated.get(&project_key) else {
            continue;
        };
        let target = if to_type == "project" {
            map.get(&to_key).cloned().unwrap_or(to_key)
        } else {
            to_key
        };
        if target == project_key && map.get(&project_key).is_none_or(|new| new == &project_key) {
            continue;
        }
        let new_key = map
            .get(&project_key)
            .map(String::as_str)
            .unwrap_or(&project_key);
        if target == new_key {
            continue;
        }
        tx.execute(
            "INSERT OR IGNORE INTO memory_link (from_id, to_key, to_type, rel) VALUES (?1, ?2, 'memory', ?3)",
            params![from_id, target, rel],
        )?;
    }
    Ok(())
}

fn cleanup_old_project_data(tx: &Connection) -> Result<()> {
    if table_exists(tx, "history_fts")? {
        tx.execute("DELETE FROM history_fts WHERE type = 'project'", [])?;
    }
    tx.execute("DELETE FROM memory_version WHERE type = 'project'", [])?;
    tx.execute(
        "DELETE FROM encode_queue WHERE keyslug LIKE 'project:%'",
        [],
    )?;
    if table_exists(tx, "memory_chunk_vec")? {
        if table_exists(tx, "memory_chunk")? {
            tx.execute(
                "DELETE FROM memory_chunk WHERE vector_id IN (SELECT vector_id FROM memory_chunk_vec WHERE type = 'project')",
                [],
            )?;
        }
        tx.execute("DELETE FROM memory_chunk_vec WHERE type = 'project'", [])?;
    }
    Ok(())
}

pub fn run(tx: &Transaction<'_>) -> Result<()> {
    let projects = project_rows(tx)?;
    let map = memory_key_map(tx, &projects)?;
    let mut migrated = HashMap::new();
    let mut new_ids = HashSet::new();
    for project in &projects {
        let new_key = &map[&project.key];
        let id = insert_project_memory(tx, project, new_key)?;
        migrated.insert(project.key.clone(), id);
        new_ids.insert(id);
    }
    let record: BTreeMap<&String, &String> = map.iter().collect();
    crate::db::meta::set(tx, META_KEY, &serde_json::to_string(&record)?)?;
    let dangling = rewrite_memory_bodies(tx, &map, &new_ids)?;
    crate::db::meta::set(
        tx,
        DANGLING_KEY,
        &serde_json::to_string(&dangling.iter().collect::<Vec<_>>())?,
    )?;
    if !dangling.is_empty() {
        tracing::warn!(
            keys = ?dangling,
            "migration 0076 left [[prj:...]] tokens naming no project"
        );
    }
    rewrite_member_tags(tx, &map)?;
    convert_memory_links(tx, &map)?;
    convert_project_links(tx, &map, &migrated)?;
    cleanup_old_project_data(tx)?;
    for project in &projects {
        let new_key = &map[&project.key];
        if let Some(&id) = migrated.get(&project.key) {
            let (title, body): (String, String) = tx.query_row(
                "SELECT title, body FROM memory WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            encode::enqueue_memory(tx, new_key, &title, &body, encode::PRIORITY_LIVE)?;
        }
    }
    Ok(())
}
