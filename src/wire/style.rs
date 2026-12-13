use crate::error::Result;
use crate::store::style::Report;

/// Rows, not prose: the score, its reasons and the metrics are visible so the hint can be
/// argued with.
pub fn to_wire_json(report: &Report) -> Result<String> {
    let rows: Vec<serde_json::Value> = report
        .rows
        .iter()
        .map(|r| serde_json::json!([r.key, r.title, r.score, r.reasons, r.metrics,]))
        .collect();
    Ok(format!(
        "{{\"scope\":\"{}\",\"scope_note\":{},\"total\":{},\"returned\":{},\"limit\":{},\
         \"skipped_identity\":{},\
         \"cols\":[\"key\",\"title\",\"score\",\"reasons\",\"metrics\"],\"rows\":{}}}",
        report.scope,
        serde_json::to_string(report.scope_note)?,
        report.total,
        report.returned,
        report.limit,
        report.skipped_identity,
        crate::wire::rows_array(&rows)
    ))
}
