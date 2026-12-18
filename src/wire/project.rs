use serde::Serialize;

use crate::error::Result;
use crate::store::project::{Project, View};

#[derive(Serialize)]
struct ProjectRow<'a>(
    &'a str,
    &'a str,
    &'a [String],
    &'a [String],
    &'a str,
    &'a str,
    &'a str,
    &'a str,
);

#[derive(Serialize)]
struct ProjectListEnvelope<'a> {
    cols: &'static [&'static str],
    projects: crate::wire::Rows<ProjectRow<'a>>,
}

pub fn list_to_wire_json(rows: &[Project]) -> Result<String> {
    let projects = rows
        .iter()
        .map(|p| {
            ProjectRow(
                &p.key,
                &p.status,
                &p.owner,
                &p.tags,
                &p.title,
                &p.goal,
                &p.start_date,
                &p.end_date,
            )
        })
        .collect();
    crate::wire::to_json(&ProjectListEnvelope {
        cols: &[
            "key",
            "status",
            "owner",
            "tags",
            "title",
            "goal",
            "start_date",
            "end_date",
        ],
        projects: crate::wire::Rows::new(projects),
    })
}

#[derive(Serialize)]
struct RefRow<'a>(&'a str, &'a Option<String>);

#[derive(Serialize)]
struct BodyRow<'a>(&'a str, &'a str);

#[derive(Serialize)]
struct ViewEnvelope<'a> {
    project: &'a Project,
    preload: crate::wire::Table<RefRow<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bodies: Option<crate::wire::Table<BodyRow<'a>>>,
}

pub fn view_to_wire_json(view: &View) -> Result<String> {
    let preload = view
        .preload
        .iter()
        .map(|r| RefRow(&r.key, &r.title))
        .collect();
    let bodies: Vec<BodyRow<'_>> = view
        .preload
        .iter()
        .filter_map(|r| r.body.as_deref().map(|body| BodyRow(&r.key, body)))
        .collect();
    let bodies = if bodies.is_empty() {
        None
    } else {
        Some(crate::wire::Table::new(
            &["key", "body"],
            crate::wire::Rows::new(bodies),
        ))
    };
    crate::wire::to_json(&ViewEnvelope {
        project: &view.project,
        preload: crate::wire::Table::new(&["key", "title"], crate::wire::Rows::new(preload)),
        bodies,
    })
}
