use crate::error::Result;
use crate::store::dupes::{DupePair, MergePlan};

/// The store's adjudication note for a dupe pair: why `class` is a body-distance hint and NEVER a
/// verdict, and which pairs in the closed set must not be re-read. Naming it in the output puts the
/// note in front of the reader BEFORE it opens two bodies — a mistake this store made three times,
/// each time paying 10–45 KB to re-confirm an answer the note already held.
///
/// ★ This is a pointer to a memory KEY, not a URL: a store that does not carry the row has a
/// dangling `see_also`, which is honest (the note does not exist here) rather than hidden.
pub const ADJUDICATION_KEY: &str = "dupes-class-is-a-body-distance-hint-not-a-verdict";

pub fn plan_to_wire_json(plan: &MergePlan) -> Result<String> {
    let steps: Vec<serde_json::Value> = plan
        .steps
        .iter()
        .map(|e| serde_json::json!([e.keep, e.absorb, e.reason]))
        .collect();
    let refused: Vec<serde_json::Value> = plan
        .refused
        .iter()
        .map(|r| serde_json::json!([r.key_a, r.key_b, r.class.as_str(), r.reason]))
        .collect();
    Ok(format!(
        "{{\"cols\":[\"keep\",\"absorb\",\"reason\"],\"count\":{},\"plan\":{},\
         \"refused_cols\":[\"key_a\",\"key_b\",\"class\",\"reason\"],\"refused_count\":{},\
         \"refused\":{},\"see_also\":\"{ADJUDICATION_KEY}\"}}",
        plan.steps.len(),
        crate::wire::rows_array(&steps),
        plan.refused.len(),
        crate::wire::rows_array(&refused)
    ))
}

pub fn to_wire_json(pairs: &[DupePair]) -> Result<String> {
    let rows: Vec<serde_json::Value> = pairs
        .iter()
        .map(|p| {
            serde_json::json!([
                p.key_a,
                p.title_a,
                p.key_b,
                p.title_b,
                ((p.distance as f64) * 10_000.0).round() / 10_000.0,
                p.class.as_str()
            ])
        })
        .collect();
    Ok(format!(
        "{{\"cols\":[\"key_a\",\"title_a\",\"key_b\",\"title_b\",\"distance\",\"class\"],\
         \"count\":{},\"pairs\":{},\"see_also\":\"{ADJUDICATION_KEY}\"}}",
        pairs.len(),
        crate::wire::rows_array(&rows)
    ))
}
