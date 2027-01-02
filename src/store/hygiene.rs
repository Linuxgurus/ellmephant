use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::key;
use crate::store::scope::Scope;
use crate::store::tags;

pub const SCOPE: &str = "store";

pub const SCOPE_NOTE: &str = "Derived at call time from live memories: types carry `hygiene-type`, runs carry `hygiene-run:<type>`, triggers carry `needs-<type>` or `needs-<key>`. Every live memory is readable after schema 0080 removed visibility tiers, so every reader sees the same registry.";

pub const TYPE_TAG: &str = "hygiene-type";
pub const RUN_PREFIX: &str = "hygiene-run:";
pub const TRIGGER_PREFIX: &str = "needs-";
pub const COST_PREFIX: &str = "hygiene-cost-";

pub const STATE_LIVE: &str = "live";
pub const STATE_WIP: &str = "wip";
pub const STATE_DECLINED: &str = "declined";
pub const STATE_PLACEHOLDER: &str = "placeholder";

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub kind: String,
    pub key: String,
    pub cost: Option<String>,
    pub state: &'static str,
    pub last_run: Option<String>,
    pub open_triggers: usize,
    pub trigger_keys: Vec<String>,
    pub next_action: String,
    pub suspect: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub scope: &'static str,
    pub scope_note: &'static str,
    pub rows: Vec<Row>,
}

struct RawRow {
    key: String,
    body: String,
    tags: Vec<String>,
    created: String,
}

fn has_token(body: &str, marker: &str) -> bool {
    body.match_indices(marker).any(|(i, _)| {
        let before = body[..i].chars().next_back();
        let after = body[i + marker.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

fn is_wip(body: &str) -> bool {
    if body.to_uppercase().contains("WIP: DO NOT FOLLOW YET") {
        return true;
    }
    body.lines()
        .map(str::trim_start)
        .find(|line| !line.is_empty())
        .is_some_and(|line| line.to_uppercase().starts_with("WIP:"))
}

fn is_placeholder(body: &str) -> bool {
    has_token(body, "PLACEHOLDER")
}

fn is_declined(body: &str) -> bool {
    has_token(body, "DECLINED")
}

fn reopen_marker_met(body: &str) -> bool {
    let lower = body.to_lowercase();
    lower.contains("reopen met")
        || lower.contains("reopen: met")
        || lower.contains("reopen condition met")
        || lower.contains("condition met")
}

fn reopen_condition(body: &str) -> Option<String> {
    for line in body.lines() {
        let Some(pos) = line.find("REOPEN") else {
            continue;
        };
        let rest = line[pos + "REOPEN".len()..]
            .trim()
            .trim_start_matches([':', '-', '—'])
            .trim();
        let rest = rest
            .strip_prefix("when ")
            .or_else(|| rest.strip_prefix("if "))
            .unwrap_or(rest)
            .trim();
        if !rest.is_empty() {
            return Some(rest.chars().take(120).collect());
        }
    }
    None
}

fn state_of(body: &str) -> &'static str {
    if is_placeholder(body) {
        STATE_PLACEHOLDER
    } else if is_wip(body) {
        STATE_WIP
    } else if is_declined(body) {
        STATE_DECLINED
    } else {
        STATE_LIVE
    }
}

fn cost_of(tags: &[String]) -> Option<String> {
    tags.iter().find_map(|tag| {
        tag.strip_prefix(COST_PREFIX)
            .or_else(|| tag.strip_prefix("cost:"))
            .or_else(|| tag.strip_prefix("cost-"))
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    })
}

fn run_date(row: &RawRow) -> String {
    if let Some(date) = key::date_in_key(&row.key) {
        return date.to_string();
    }
    row.created.get(..10).unwrap_or(&row.created).to_string()
}

fn next_action(
    kind: &str,
    state: &'static str,
    body: &str,
    last_run: Option<&str>,
    open_triggers: usize,
    suspect: bool,
) -> String {
    if state == STATE_PLACEHOLDER {
        return format!("nothing can find {kind} yet — name the detector before writing rules");
    }
    if state == STATE_WIP {
        return "finish WIP tuning: test and price before following".to_string();
    }
    if state == STATE_DECLINED {
        if suspect {
            return format!(
                "SUSPECT: REOPEN condition may be met for {kind} — re-check the decline"
            );
        }
        return match reopen_condition(body) {
            Some(condition) => format!("declined; REOPEN: {condition}"),
            None => "declined; no REOPEN condition stated".to_string(),
        };
    }
    if open_triggers > 0 {
        return format!("run {kind} — clear {open_triggers} open trigger(s)");
    }
    if last_run.is_none() {
        return format!("run {kind} — no run recorded");
    }
    "—".to_string()
}

pub fn compute(conn: &Connection) -> Result<Report> {
    let scope = Scope::all_live();
    let raw: Vec<RawRow> = scope.rows(
        conn,
        "SELECT key, body, tags, created FROM memory WHERE {pred} ORDER BY key",
        |r| {
            let key: String = r.get(0)?;
            let body: String = r.get(1)?;
            let tags_raw: String = r.get(2)?;
            let created: String = r.get(3)?;
            Ok(RawRow {
                key,
                body,
                tags: tags::decode(&tags_raw),
                created,
            })
        },
    )?;

    let mut types: Vec<RawRow> = Vec::new();
    let mut aliases: BTreeMap<String, usize> = BTreeMap::new();
    for row in raw.iter() {
        if !row.tags.iter().any(|tag| tag == TYPE_TAG) {
            continue;
        }
        let kind = row
            .key
            .strip_prefix("hygiene-")
            .unwrap_or(row.key.as_str())
            .to_string();
        let index = types.len();
        aliases.insert(kind.clone(), index);
        aliases.insert(row.key.clone(), index);
        types.push(RawRow {
            key: row.key.clone(),
            body: row.body.clone(),
            tags: row.tags.clone(),
            created: row.created.clone(),
        });
    }

    let mut triggers: Vec<BTreeSet<String>> = vec![BTreeSet::new(); types.len()];
    let mut last_runs: Vec<Option<String>> = vec![None; types.len()];

    for row in &raw {
        for tag in &row.tags {
            if let Some(suffix) = tag.strip_prefix(TRIGGER_PREFIX)
                && let Some(index) = aliases.get(suffix)
            {
                triggers[*index].insert(row.key.clone());
            }
            if let Some(suffix) = tag.strip_prefix(RUN_PREFIX)
                && let Some(index) = aliases.get(suffix)
            {
                let date = run_date(row);
                let replace = last_runs[*index]
                    .as_ref()
                    .is_none_or(|current| date.as_str() > current.as_str());
                if replace {
                    last_runs[*index] = Some(date);
                }
            }
        }
    }

    let rows = types
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let kind = row
                .key
                .strip_prefix("hygiene-")
                .unwrap_or(row.key.as_str())
                .to_string();
            let state = state_of(&row.body);
            let open_triggers = triggers[index].len();
            let last_run = last_runs[index].clone();
            let suspect = state == STATE_DECLINED
                && (last_run.is_some()
                    || open_triggers > 0
                    || (is_declined(&row.body) && reopen_marker_met(&row.body)));
            let action = next_action(
                &kind,
                state,
                &row.body,
                last_run.as_deref(),
                open_triggers,
                suspect,
            );
            Row {
                kind,
                key: row.key.clone(),
                cost: cost_of(&row.tags),
                state,
                last_run,
                open_triggers,
                trigger_keys: triggers[index].iter().cloned().collect(),
                next_action: action,
                suspect,
            }
        })
        .collect();

    Ok(Report {
        scope: SCOPE,
        scope_note: SCOPE_NOTE,
        rows,
    })
}
