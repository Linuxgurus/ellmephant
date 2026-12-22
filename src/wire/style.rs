use serde::Serialize;

use crate::error::Result;
use crate::store::audience::ReportScope;
use crate::store::style::{Report, StyleMetrics};

#[derive(Serialize)]
struct StyleRow<'a>(&'a str, &'a str, u8, &'a [&'static str], &'a StyleMetrics);

#[derive(Serialize)]
struct StyleEnvelope<'a> {
    scope: &'a str,
    scope_note: &'a str,
    scope_info: &'a ReportScope,
    total: usize,
    returned: usize,
    limit: usize,
    skipped_identity: usize,
    cols: &'static [&'static str],
    rows: crate::wire::Rows<StyleRow<'a>>,
}

/// Rows, not prose: the score, its reasons and the metrics are visible so the hint can be
/// argued with.
pub fn to_wire_json(report: &Report) -> Result<String> {
    let rows = report
        .rows
        .iter()
        .map(|r| StyleRow(&r.key, &r.title, r.score, &r.reasons, &r.metrics))
        .collect();
    crate::wire::to_json(&StyleEnvelope {
        scope: report.scope,
        scope_note: report.scope_note,
        scope_info: &report.scope_info,
        total: report.total,
        returned: report.returned,
        limit: report.limit,
        skipped_identity: report.skipped_identity,
        cols: &["key", "title", "score", "reasons", "metrics"],
        rows: crate::wire::Rows::new(rows),
    })
}
