use serde::Serialize;

use crate::error::Result;
use crate::store::audience::ReportScope;
use crate::store::garbage::{Components, Evidence, Report};

#[derive(Serialize)]
struct GarbageRow<'a>(
    &'a str,
    &'a str,
    &'a str,
    f64,
    &'a str,
    &'a str,
    &'a Components,
    &'a Option<Evidence>,
);

#[derive(Serialize)]
struct GarbageEnvelope<'a> {
    scope: &'a str,
    scope_note: &'a str,
    scope_info: &'a ReportScope,
    total: usize,
    returned: usize,
    limit: usize,
    include_protected: bool,
    include_text_classes: bool,
    cols: &'static [&'static str],
    rows: crate::wire::Rows<GarbageRow<'a>>,
}

/// Rows, not prose: the score and each component are visible so the ranking can be argued with.
/// `evidence` is one JSON object per row (or `null` when the caller asked for none).
pub fn to_wire_json(report: &Report) -> Result<String> {
    let rows = report
        .rows
        .iter()
        .map(|r| {
            GarbageRow(
                r.class,
                &r.key,
                &r.title,
                r.score,
                &r.reason,
                r.likely_verb,
                &r.components,
                &r.evidence,
            )
        })
        .collect();
    crate::wire::to_json(&GarbageEnvelope {
        scope: report.scope,
        scope_note: report.scope_note,
        scope_info: &report.scope_info,
        total: report.total,
        returned: report.returned,
        limit: report.limit,
        include_protected: report.include_protected,
        include_text_classes: report.include_text_classes,
        cols: &[
            "class",
            "key",
            "title",
            "score",
            "reason",
            "likely_verb",
            "components",
            "evidence",
        ],
        rows: crate::wire::Rows::new(rows),
    })
}
