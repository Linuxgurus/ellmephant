use serde::Serialize;

use crate::error::Result;
use crate::store::audience::ReportScope;
use crate::store::links::{Audit, Backlink, DanglingEdge, Kind};

#[derive(Serialize)]
struct EdgeRow<'a>(&'a str, &'a str, &'static str, &'static str);

impl<'a> EdgeRow<'a> {
    fn new(e: &'a DanglingEdge) -> Self {
        Self(
            &e.from_key,
            &e.to_key,
            e.to_type.as_str(),
            e.from_type.as_str(),
        )
    }
}

#[derive(Serialize)]
struct DanglingEnvelope<'a> {
    cols: &'static [&'static str],
    scope_info: &'a ReportScope,
    targets: usize,
    dangling: crate::wire::Rows<EdgeRow<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    withheld: Option<crate::wire::Rows<EdgeRow<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    withheld_targets: Option<usize>,
}

pub fn dangling_to_wire_json(audit: &Audit) -> Result<String> {
    let rows = audit.dangling.iter().map(EdgeRow::new).collect();
    let (withheld, withheld_targets) = match &audit.withheld {
        Some(edges) => (
            Some(crate::wire::Rows::new(
                edges.iter().map(EdgeRow::new).collect(),
            )),
            Some(dangling_targets(edges)),
        ),
        None => (None, None),
    };
    crate::wire::to_json(&DanglingEnvelope {
        cols: &["from", "to", "to_type", "from_type"],
        scope_info: &audit.scope_info,
        targets: dangling_targets(&audit.dangling),
        dangling: crate::wire::Rows::new(rows),
        withheld,
        withheld_targets,
    })
}

#[derive(Serialize)]
struct BacklinkRow<'a>(&'a str, &'a str, &'static str);

#[derive(Serialize)]
struct BacklinksEnvelope<'a> {
    cols: &'static [&'static str],
    backlinks: crate::wire::Rows<BacklinkRow<'a>>,
}

pub fn backlinks_to_wire_json(rows: &[Backlink]) -> Result<String> {
    let backlinks = rows
        .iter()
        .map(|b| BacklinkRow(&b.key, &b.title, b.from_type.as_str()))
        .collect();
    crate::wire::to_json(&BacklinksEnvelope {
        cols: &["key", "title", "from_type"],
        backlinks: crate::wire::Rows::new(backlinks),
    })
}

pub fn dangling_targets(edges: &[DanglingEdge]) -> usize {
    let mut targets: Vec<(&str, Kind)> = edges
        .iter()
        .map(|e| (e.to_key.as_str(), e.to_type))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    targets.len()
}
