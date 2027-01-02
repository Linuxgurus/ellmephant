use serde::Serialize;

use crate::error::Result;
use crate::store::hygiene::Report;

#[derive(Serialize)]
struct HygieneRow<'a>(
    &'a str,
    Option<&'a str>,
    &'a str,
    Option<&'a str>,
    usize,
    &'a str,
    bool,
    &'a str,
    &'a [String],
);

#[derive(Serialize)]
struct HygieneEnvelope<'a> {
    scope: &'a str,
    scope_note: &'a str,
    cols: &'static [&'static str],
    rows: crate::wire::Rows<HygieneRow<'a>>,
}

pub fn to_wire_json(report: &Report) -> Result<String> {
    let rows = report
        .rows
        .iter()
        .map(|row| {
            HygieneRow(
                &row.kind,
                row.cost.as_deref(),
                row.state,
                row.last_run.as_deref(),
                row.open_triggers,
                &row.next_action,
                row.suspect,
                &row.key,
                &row.trigger_keys,
            )
        })
        .collect();
    crate::wire::to_json(&HygieneEnvelope {
        scope: report.scope,
        scope_note: report.scope_note,
        cols: &[
            "type",
            "cost",
            "state",
            "last_run",
            "open_triggers",
            "next_action",
            "suspect",
            "key",
            "trigger_keys",
        ],
        rows: crate::wire::Rows::new(rows),
    })
}
