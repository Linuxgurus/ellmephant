use rusqlite::Connection;

use crate::error::Result;
use crate::store::audience::Reader;
use crate::store::tags;

pub const PROJECT_TAG: &str = "project";
pub const STATUS_PREFIX: &str = "status:";
pub const MEMBER_PREFIX: &str = "prj:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDoc {
    pub key: String,
    pub title: String,
    pub status: String,
    pub goal: String,
    pub state: String,
    pub owner: Vec<String>,
    pub start_date: String,
    pub end_date: String,
    pub preload: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    pub goal: String,
    pub state: String,
    pub owner: Vec<String>,
    pub start_date: String,
    pub end_date: String,
    pub preload: Vec<String>,
}

pub fn render_body(fields: &Fields) -> String {
    let mut out = format!(
        "## Goal\n{}\n\n## State\n{}\n\n## Fields",
        fields.goal, fields.state
    );
    if !fields.owner.is_empty() {
        out.push_str(&format!("\nowner: {}", fields.owner.join(", ")));
    }
    if !fields.start_date.is_empty() {
        out.push_str(&format!("\nstart_date: {}", fields.start_date));
    }
    if !fields.end_date.is_empty() {
        out.push_str(&format!("\nend_date: {}", fields.end_date));
    }
    if !fields.preload.is_empty() {
        out.push_str(&format!("\npreload: {}", fields.preload.join(", ")));
    }
    out
}

fn section<'a>(body: &'a str, name: &str, next: Option<&str>) -> &'a str {
    let marker = format!("## {name}\n");
    let Some(start) = body.find(&marker) else {
        return "";
    };
    let start = start + marker.len();
    let rest = &body[start..];
    let end = next
        .and_then(|n| rest.find(&format!("\n## {n}\n")))
        .unwrap_or(rest.len());
    rest[..end].trim_end_matches('\n')
}

pub fn parse_body(body: &str) -> Fields {
    let goal = section(body, "Goal", Some("State")).to_string();
    let state = section(body, "State", Some("Fields")).to_string();
    let fields_block = body
        .find("\n## Fields\n")
        .map(|i| &body[i + "\n## Fields\n".len()..])
        .unwrap_or("");
    let mut fields = Fields {
        goal,
        state,
        ..Default::default()
    };
    for line in fields_block.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim() {
            "owner" => {
                fields.owner = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "start_date" => fields.start_date = value.to_string(),
            "end_date" => fields.end_date = value.to_string(),
            "preload" => {
                fields.preload = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            _ => {}
        }
    }
    fields
}

pub fn parse(key: &str, title: &str, tags_raw: &str, body: &str) -> Option<ProjectDoc> {
    let tags = tags::decode(tags_raw);
    if !tags.iter().any(|t| t == PROJECT_TAG) {
        return None;
    }
    let status = tags
        .iter()
        .find_map(|t| t.strip_prefix(STATUS_PREFIX))
        .unwrap_or("todo")
        .to_string();
    let fields = parse_body(body);
    Some(ProjectDoc {
        key: key.to_string(),
        title: title.to_string(),
        status,
        goal: fields.goal,
        state: fields.state,
        owner: fields.owner,
        start_date: fields.start_date,
        end_date: fields.end_date,
        preload: fields.preload,
    })
}

pub fn list_open(conn: &Connection, reader: &Reader) -> Result<Vec<ProjectDoc>> {
    let scope = reader.scope();
    let rows = scope.rows(
        conn,
        "SELECT key, title, tags, body FROM memory \
          WHERE {pred} AND (',' || tags || ',') LIKE '%,project,%' ORDER BY key",
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )?;
    let mut out = Vec::new();
    for (key, title, tags_raw, body) in rows {
        let Some(doc) = parse(&key, &title, &tags_raw, &body) else {
            continue;
        };
        if doc.status == "done" || doc.status == "aborted" {
            continue;
        }
        out.push(doc);
    }
    Ok(out)
}

pub fn count(conn: &Connection, reader: &Reader) -> Result<i64> {
    let scope = reader.scope();
    let rows = scope.rows(
        conn,
        "SELECT tags FROM memory \
          WHERE {pred} AND (',' || tags || ',') LIKE '%,project,%'",
        |r| r.get::<_, String>(0),
    )?;
    let mut n = 0i64;
    for row in rows {
        if tags::decode(&row).iter().any(|t| t == PROJECT_TAG) {
            n += 1;
        }
    }
    Ok(n)
}
