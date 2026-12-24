use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::names::Pen;
use crate::search::MatchMode;
use crate::search::lexical::Matcher;
use crate::store::links::Kind;
use crate::store::{codec, encode, links, slug, tags, version};

const LEGACY_PREFIX: &str = "prj-";

fn strip_marker(raw: &str) -> &str {
    let raw = raw.trim();
    match raw
        .strip_prefix(links::PROJECT_MARKER)
        .or_else(|| raw.strip_prefix(LEGACY_PREFIX))
    {
        Some(rest) => rest.trim(),
        None => raw,
    }
}

pub fn normalize_key(raw: &str) -> String {
    slug::slugify(strip_marker(raw))
}

fn resolve_key(conn: &Connection, p: &Project) -> Result<String> {
    if p.key.trim().is_empty() {
        let base = normalize_key(&p.title);
        let taken = taken_keys(conn, &base)?;
        return Ok(slug::unique_slug(&base, &taken));
    }
    if strip_marker(&p.key).trim().is_empty() {
        return Err(Error::Project("empty project key".into()));
    }
    Ok(normalize_key(&p.key))
}

pub const STATUSES: &[&str] = &["todo", "active", "paused", "done", "aborted"];

pub const ENDED_STATUSES: &[&str] = &["done", "aborted"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Project {
    #[serde(skip)]
    pub rowid: i64,
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub owner: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub start_date: String,
    #[serde(default)]
    pub end_date: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub asserted_by: Option<Pen>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_written_by: Option<Pen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hydrate {
    #[default]
    None,
    Snippet,
    Full,
}

impl Hydrate {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_lowercase().as_str() {
            "" | "none" => Ok(Hydrate::None),
            "snippet" => Ok(Hydrate::Snippet),
            "full" => Ok(Hydrate::Full),
            other => Err(Error::Project(format!(
                "unknown hydrate `{other}` (one of: none, snippet, full)"
            ))),
        }
    }

    fn body(self, body: &str) -> Option<String> {
        match self {
            Hydrate::None => None,
            Hydrate::Snippet => Some(crate::search::snippet(body, crate::search::SNIPPET_CHARS)),
            Hydrate::Full => Some(body.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Ref {
    pub key: String,
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub project: Project,
    pub preload: Vec<Ref>,
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub status: Option<String>,
    pub tags: Vec<String>,
    pub owner: Vec<String>,
    pub pattern: Option<String>,
    pub mode: MatchMode,
    pub query: Option<String>,
    pub k: Option<usize>,
    pub max_distance: Option<f32>,
}

fn taken_keys(conn: &Connection, base: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT key FROM project WHERE key LIKE ?1")?;
    let rows = stmt.query_map(params![format!("{base}%")], |r| r.get::<_, String>(0))?;
    let mut set = HashSet::new();
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

fn choice(value: &str, allowed: &[&str], default: &str, field: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(default.to_string());
    }
    if allowed.contains(&value) {
        Ok(value.to_string())
    } else {
        Err(Error::Project(format!(
            "unknown {field} `{value}` (one of: {})",
            allowed.join(", ")
        )))
    }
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

fn date_field(value: &str, field: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || is_iso_date(value) {
        Ok(value.to_string())
    } else {
        Err(Error::Project(format!(
            "`{field}` must be an ISO date (`YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`), not `{value}`"
        )))
    }
}

pub fn upsert(conn: &Connection, p: &Project, preload: Option<&[String]>) -> Result<String> {
    upsert_as(conn, p, preload, None, None)
}

fn upsert_as(
    conn: &Connection,
    p: &Project,
    preload: Option<&[String]>,
    acted_by: Option<&Pen>,
    note: Option<&str>,
) -> Result<String> {
    let tx = conn.unchecked_transaction()?;
    let key = upsert_in_tx(&tx, p, preload, acted_by, note)?;
    tx.commit()?;
    Ok(key)
}

const STATE_MATERIAL_DIFF: usize = 200;

fn state_material(old: &str, new: &str) -> bool {
    if old == new {
        return false;
    }
    let old = old.trim();
    let new = new.trim();
    if old.is_empty() || new.is_empty() {
        return true;
    }
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let diff = if old_chars.len() == new_chars.len() {
        old_chars
            .iter()
            .zip(new_chars.iter())
            .filter(|(a, b)| a != b)
            .count()
    } else {
        old_chars.len().abs_diff(new_chars.len())
    };
    let longest = old_chars.len().max(new_chars.len()).max(1);
    diff >= STATE_MATERIAL_DIFF || diff * 4 >= longest
}

pub(in crate::store) fn upsert_in_tx(
    conn: &Connection,
    p: &Project,
    preload: Option<&[String]>,
    acted_by: Option<&Pen>,
    note: Option<&str>,
) -> Result<String> {
    let key = resolve_key(conn, p)?;
    let status = choice(&p.status, STATUSES, "todo", "status")?;
    let owner = encode_owners(&p.owner)?;
    let start_date = date_field(&p.start_date, "start_date")?;
    let end_date = date_field(&p.end_date, "end_date")?;
    let ended = ENDED_STATUSES.contains(&status.as_str());
    if !end_date.is_empty() && !ended {
        return Err(Error::Project(format!(
            "`end_date` on a project that has not ended (`status` is `{status}`): set `status` to {} \
             to end it, or leave the date out",
            ENDED_STATUSES.join(" or ")
        )));
    }
    let encoded_preload = preload.map(encode_preload).transpose()?;
    let existing = get(conn, &key)?;
    let document_changed = existing
        .as_ref()
        .is_none_or(|old| old.title != p.title || old.goal != p.goal || old.state != p.state);
    let should_embed = existing.as_ref().is_none_or(|old| {
        old.title != p.title
            || old.goal != p.goal
            || (old.state != p.state && state_material(&old.state, &p.state))
    });
    if document_changed && let Some(old) = &existing {
        version::snapshot(conn, Kind::Project, old.rowid, &key, note)?;
    }
    let asserted_new = p.asserted_by.as_ref().or(acted_by);
    let last_new = acted_by.or(p.last_written_by.as_ref());
    conn.execute(
        "INSERT INTO project (key, title, goal, state, status, owner, tags, created, updated,
                              start_date, end_date, asserted_by, last_written_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                 COALESCE(NULLIF(?8, ''), datetime('now')),
                 COALESCE(NULLIF(?9, ''), datetime('now')),
                 CASE WHEN ?10 <> '' THEN ?10
                      WHEN ?5 <> 'todo' THEN datetime('now')
                      ELSE '' END,
                 CASE WHEN ?12 THEN COALESCE(NULLIF(?11, ''), datetime('now')) ELSE '' END,
                 ?13, ?14)
         ON CONFLICT(key) DO UPDATE SET
             title = excluded.title,
             goal = excluded.goal,
             state = excluded.state,
             status = excluded.status,
             owner = excluded.owner,
             tags = excluded.tags,
             updated = excluded.updated,
             start_date = CASE WHEN ?10 <> '' THEN ?10
                               WHEN project.start_date <> '' THEN project.start_date
                               WHEN ?5 <> 'todo' THEN datetime('now')
                               ELSE '' END,
             end_date = CASE WHEN ?12
                             THEN COALESCE(NULLIF(?11, ''), NULLIF(project.end_date, ''),
                                           datetime('now'))
                             ELSE '' END,
             asserted_by = COALESCE(project.asserted_by, excluded.asserted_by),
             last_written_by = COALESCE(excluded.last_written_by, project.last_written_by)",
        params![
            key,
            p.title,
            p.goal,
            p.state,
            status,
            owner,
            tags::encode(&p.tags),
            p.created,
            p.updated,
            start_date,
            end_date,
            ended,
            asserted_new,
            last_new,
        ],
    )?;
    if let Some(encoded) = encoded_preload {
        conn.execute(
            "UPDATE project SET mem_preload = ?2 WHERE key = ?1",
            params![key, encoded],
        )?;
    }
    if should_embed {
        encode::enqueue_project(
            conn,
            &key,
            &p.title,
            &p.goal,
            &p.state,
            encode::PRIORITY_LIVE,
        )?;
    }
    write_links(conn, &key, &p.state)?;
    Ok(key)
}

fn encode_preload(keys: &[String]) -> Result<String> {
    let mut seen = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for raw in keys {
        if raw.trim().is_empty() {
            continue;
        }
        let (kind, token) = links::parse_target(raw.trim());
        if kind == links::Kind::Project {
            return Err(Error::Project(format!(
                "`preload` holds memory keys; `{raw}` names a project — write it `{}`, or forget the \
                 marker to point at a memory of that name",
                links::PROJECT_MARKER
            )));
        }
        let memory_key = slug::slugify(&token);
        if seen.insert(memory_key.clone()) {
            out.push(memory_key);
        }
    }
    Ok(out.join(","))
}

fn decode_preload(raw: &str) -> Vec<String> {
    codec::split(raw)
}

pub fn encode_owners(owners: &[String]) -> Result<String> {
    let mut seen = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for owner in owners {
        let name = owner.trim();
        if name.is_empty() {
            continue;
        }
        if name.contains(codec::DELIMITER) {
            return Err(Error::Project(format!(
                "`{name}` contains a comma; owners are stored as a comma-joined list, so a name \
                 cannot carry one. Write the name without the comma — a name is free text, so the \
                 delimiter cannot be folded away the way a tag's is"
            )));
        }
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        out.push(name.to_string());
    }
    out.sort_by_key(|name| name.to_lowercase());
    Ok(out.join(","))
}

fn decode_owners(raw: &str) -> Vec<String> {
    codec::split(raw)
}

#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub key: Option<String>,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub state: Option<String>,
    pub status: Option<String>,
    pub owner: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub preload: Option<Vec<String>>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub acted_by: Option<Pen>,
    pub version_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub key: String,
    pub created: bool,
}

pub fn merge(conn: &Connection, patch: &Patch) -> Result<MergeOutcome> {
    validate_patch(patch)?;
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let probe = Project {
        key: patch.key.clone().unwrap_or_default(),
        title: patch.title.clone().unwrap_or_default(),
        ..Default::default()
    };
    let key = resolve_key(&tx, &probe)?;
    let existing = get(&tx, &key)?;
    let created = existing.is_none();

    let merged = merged_with(existing.as_ref(), &key, patch)?;
    let (status, end_date) = settle_status(patch, existing.as_ref(), &merged)?;
    let merged = Project {
        status,
        end_date,
        ..merged
    };

    let key = upsert_in_tx(
        &tx,
        &merged,
        patch.preload.as_deref(),
        patch.acted_by.as_ref(),
        patch.version_note.as_deref(),
    )?;
    tx.commit()?;
    Ok(MergeOutcome { key, created })
}

fn validate_patch(patch: &Patch) -> Result<()> {
    if patch.status.as_ref().is_some_and(|s| s.trim().is_empty()) {
        return Err(Error::Project(
            "`status` cannot be empty; omit it to leave the stored status alone".into(),
        ));
    }
    if patch.title.as_ref().is_some_and(|t| t.trim().is_empty()) {
        return Err(Error::Project(
            "`title` cannot be empty; omit it to leave the stored title alone".into(),
        ));
    }
    Ok(())
}

fn merged_with(existing: Option<&Project>, key: &str, patch: &Patch) -> Result<Project> {
    let Some(old) = existing else {
        if patch.title.as_ref().is_none_or(|t| t.trim().is_empty()) {
            return Err(Error::Project(
                "a new project needs a `title`; an existing key can be patched field by field"
                    .into(),
            ));
        }
        return Ok(Project {
            key: key.to_string(),
            title: patch.title.clone().unwrap_or_default(),
            goal: patch.goal.clone().unwrap_or_default(),
            state: patch.state.clone().unwrap_or_default(),
            status: patch.status.clone().unwrap_or_default(),
            owner: patch.owner.clone().unwrap_or_default(),
            tags: patch.tags.clone().unwrap_or_default(),
            start_date: patch.start_date.clone().unwrap_or_default(),
            ..Default::default()
        });
    };
    Ok(Project {
        key: key.to_string(),
        title: patch.title.clone().unwrap_or_else(|| old.title.clone()),
        goal: patch.goal.clone().unwrap_or_else(|| old.goal.clone()),
        state: patch.state.clone().unwrap_or_else(|| old.state.clone()),
        status: patch.status.clone().unwrap_or_else(|| old.status.clone()),
        owner: patch.owner.clone().unwrap_or_else(|| old.owner.clone()),
        tags: patch.tags.clone().unwrap_or_else(|| old.tags.clone()),
        start_date: patch
            .start_date
            .clone()
            .unwrap_or_else(|| old.start_date.clone()),
        ..Default::default()
    })
}

fn settle_status(
    patch: &Patch,
    existing: Option<&Project>,
    merged: &Project,
) -> Result<(String, String)> {
    let status = choice(&merged.status, STATUSES, "todo", "status")?;
    let ended = ENDED_STATUSES.contains(&status.as_str());
    let stated_end = patch.end_date.clone().filter(|d| !d.trim().is_empty());
    if stated_end.is_some() && !ended {
        return Err(Error::Project(format!(
            "`end_date` on a project that has not ended (`status` is `{status}`): set `status` to {} \
             to end it, or leave the date out",
            ENDED_STATUSES.join(" or ")
        )));
    }
    let end_date = if ended {
        stated_end
            .or_else(|| {
                existing
                    .map(|old| old.end_date.clone())
                    .filter(|d| !d.is_empty())
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    Ok((status, end_date))
}

const PROJECT_COLUMNS: &str = "rowid, key, title, goal, state, status, owner, tags, created, \
                                updated, start_date, end_date, asserted_by, last_written_by";

fn row_to_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let tags: String = r.get(7)?;
    let owner: String = r.get(6)?;
    let pen = |idx: usize| -> rusqlite::Result<Option<Pen>> {
        let raw: Option<String> = r.get(idx)?;
        Ok(raw.and_then(|name| Pen::new(&name).ok()))
    };
    Ok(Project {
        rowid: r.get(0)?,
        key: r.get(1)?,
        title: r.get(2)?,
        goal: r.get(3)?,
        state: r.get(4)?,
        status: r.get(5)?,
        owner: decode_owners(&owner),
        tags: tags::decode(&tags),
        created: r.get(8)?,
        updated: r.get(9)?,
        start_date: r.get(10)?,
        end_date: r.get(11)?,
        asserted_by: pen(12)?,
        last_written_by: pen(13)?,
    })
}

pub fn get(conn: &Connection, key: &str) -> Result<Option<Project>> {
    let key = normalize_key(key);
    Ok(conn
        .query_row(
            &format!("SELECT {PROJECT_COLUMNS} FROM project WHERE key = ?1"),
            params![key],
            row_to_project,
        )
        .optional()?)
}

pub fn preload(
    conn: &Connection,
    key: &str,
    hydrate: Hydrate,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<Ref>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT mem_preload FROM project WHERE key = ?1",
            params![normalize_key(key)],
            |r| r.get(0),
        )
        .optional()?;
    let keys = raw.map_or_else(Vec::new, |raw| decode_preload(&raw));
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; keys.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT key, title, body, audience, keep_until FROM memory WHERE key IN ({placeholders})"
    ))?;
    let rows: HashMap<String, (String, String, crate::names::Audience, Option<String>)> = stmt
        .query_map(rusqlite::params_from_iter(keys.iter()), |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let resolver = crate::store::visibility::AudienceResolver::new(reader);
    let now = crate::store::clock::now(conn)?;
    let mut out = Vec::new();
    for key in keys {
        match rows.get(&key) {
            Some((title, body, audience, keep_until)) => {
                let row = crate::store::visibility::AudienceRow {
                    audience: audience.clone(),
                    keep_until: keep_until.clone(),
                };
                if resolver.sees(&row, &now) {
                    out.push(Ref {
                        key,
                        title: Some(title.clone()),
                        body: hydrate.body(body),
                    });
                }
            }
            None => {
                // A deleted preload target still shows up unresolved unless its newest
                // version snapshot is addressed to someone else.
                if let Some(row) = resolver.row(conn, &key)?
                    && !resolver.sees(&row, &now)
                {
                    continue;
                }
                out.push(Ref {
                    key,
                    title: None,
                    body: None,
                });
            }
        }
    }
    Ok(out)
}

pub fn repoint_preload(conn: &Connection, from: &str, into: &str) -> Result<usize> {
    let from = slug::slugify(from);
    let into = slug::slugify(into);
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT key, mem_preload FROM project")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut changed = 0;
    for (key, raw) in rows {
        let keys = decode_preload(&raw);
        if !keys.iter().any(|k| k == &from) {
            continue;
        }
        let mut repointed: Vec<String> = Vec::new();
        for k in keys {
            let k = if k == from { into.clone() } else { k };
            if !repointed.contains(&k) {
                repointed.push(k);
            }
        }
        conn.execute(
            "UPDATE project SET mem_preload = ?2, updated = datetime('now') WHERE key = ?1",
            params![key, encode_preload(&repointed)?],
        )?;
        changed += 1;
    }
    Ok(changed)
}

pub fn view(
    conn: &Connection,
    key: &str,
    hydrate: Hydrate,
    reader: &crate::store::audience::Reader,
) -> Result<Option<View>> {
    let Some(project) = get(conn, key)? else {
        return Ok(None);
    };
    Ok(Some(View {
        preload: preload(conn, &project.key, hydrate, reader)?,
        project,
    }))
}

pub fn list(conn: &Connection, filter: &Filter) -> Result<Vec<Project>> {
    list_ranked(conn, filter, None)
}

pub fn list_ranked(
    conn: &Connection,
    filter: &Filter,
    ranking: Option<&[(String, f32)]>,
) -> Result<Vec<Project>> {
    let matcher = match filter.pattern.as_deref().map(str::trim) {
        Some(pattern) if !pattern.is_empty() => Some(Matcher::new(pattern, filter.mode)?),
        _ => None,
    };
    let status = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let wanted: Vec<String> = filter
        .tags
        .iter()
        .filter_map(|t| tags::normalize(t))
        .collect();
    let owners: Vec<String> = filter
        .owner
        .iter()
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty())
        .collect();

    let mut stmt = conn.prepare(&format!(
        "SELECT {PROJECT_COLUMNS} FROM project ORDER BY key"
    ))?;
    let rows = stmt.query_map([], row_to_project)?;
    let mut out = Vec::new();
    for row in rows {
        let project = row?;
        if status.is_some_and(|s| project.status != s) {
            continue;
        }
        if !wanted.iter().all(|t| project.tags.contains(t)) {
            continue;
        }
        if !owners
            .iter()
            .all(|want| project.owner.iter().any(|o| o.to_lowercase() == *want))
        {
            continue;
        }
        if let Some(matcher) = &matcher {
            let fields = [&project.key, &project.title, &project.goal, &project.state];
            if !fields.into_iter().any(|f| matcher.matches(f)) {
                continue;
            }
        }
        out.push(project);
    }
    if let Some(ranking) = ranking {
        let order: HashMap<&str, usize> = ranking
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_str(), i))
            .collect();
        out.retain(|p| order.contains_key(p.key.as_str()));
        out.sort_by_key(|p| order[p.key.as_str()]);
    }
    Ok(out)
}

pub fn dangling(conn: &Connection) -> Result<Vec<links::Dangling>> {
    let mut rows: Vec<(String, links::Kind, String)> = Vec::new();
    let present: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT key FROM memory")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()?
    };
    let mut stmt = conn.prepare("SELECT key, mem_preload FROM project")?;
    let projects = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in projects {
        let (project_key, raw) = row?;
        for key in decode_preload(&raw) {
            if !present.contains(&key) {
                rows.push((key, links::Kind::Memory, project_key.clone()));
            }
        }
    }
    rows.sort();
    links::group_dangling(rows)
}

pub fn count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT count(*) FROM project", [], |r| r.get(0))?)
}

pub fn open(conn: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT key, status, coalesce(goal, '') FROM project \
         WHERE status NOT IN ('done', 'aborted') ORDER BY status, key",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(crate::error::Error::from)
}

pub mod graph;
pub mod history;
pub(in crate::store) use graph::{reparse, rewrite_states, write_links};
pub use history::delete;

#[cfg(test)]
mod tests;
