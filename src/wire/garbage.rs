use crate::error::Result;
use crate::store::garbage::Report;

/// Rows, not prose: the score and each component are visible so the ranking can be argued with.
/// `evidence` is one JSON object per row (or `null` when the caller asked for none).
pub fn to_wire_json(report: &Report) -> Result<String> {
    let rows: Vec<serde_json::Value> = report
        .rows
        .iter()
        .map(|r| {
            serde_json::json!([
                r.class,
                r.key,
                r.title,
                r.score,
                r.reason,
                r.likely_verb,
                r.components,
                r.evidence,
            ])
        })
        .collect();
    Ok(format!(
        "{{\"scope\":\"{}\",\"scope_note\":{},\"total\":{},\"returned\":{},\"limit\":{},\
         \"include_protected\":{},\"include_text_classes\":{},\
         \"cols\":[\"class\",\"key\",\"title\",\"score\",\"reason\",\"likely_verb\",\"components\",\"evidence\"],\
         \"rows\":{}}}",
        report.scope,
        serde_json::to_string(report.scope_note)?,
        report.total,
        report.returned,
        report.limit,
        report.include_protected,
        report.include_text_classes,
        crate::wire::rows_array(&rows)
    ))
}
