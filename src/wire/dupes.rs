use serde::Serialize;

use crate::error::Result;
use crate::store::audience::ReportScope;
use crate::store::dupes::{DupePair, MergePlan};

/// The store's adjudication note for a dupe pair: why `class` is a body-distance hint and NEVER a
/// verdict, and which pairs in the closed set must not be re-read. Naming it in the output puts the
/// note in front of the reader BEFORE it opens two bodies — a mistake this store made three times,
/// each time paying 10–45 KB to re-confirm an answer the note already held.
///
/// ★ This is a pointer to a memory KEY, not a URL: a store that does not carry the row has a
/// dangling `see_also`, which is honest (the note does not exist here) rather than hidden.
pub const ADJUDICATION_KEY: &str = "dupes-class-is-a-body-distance-hint-not-a-verdict";

#[derive(Serialize)]
struct PlanRow<'a>(&'a str, &'a str, &'a str);

#[derive(Serialize)]
struct RefusalRow<'a>(&'a str, &'a str, &'static str, &'a str);

#[derive(Serialize)]
struct PlanEnvelope<'a> {
    cols: &'static [&'static str],
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope_info: Option<&'a ReportScope>,
    plan: crate::wire::Rows<PlanRow<'a>>,
    refused_cols: &'static [&'static str],
    refused_count: usize,
    refused: crate::wire::Rows<RefusalRow<'a>>,
    see_also: &'static str,
}

pub fn plan_to_wire_json(plan: &MergePlan) -> Result<String> {
    plan_to_wire_json_scoped(plan, None)
}

pub fn plan_to_wire_json_scoped(
    plan: &MergePlan,
    scope_info: Option<&ReportScope>,
) -> Result<String> {
    let steps = plan
        .steps
        .iter()
        .map(|e| PlanRow(&e.keep, &e.absorb, &e.reason))
        .collect();
    let refused = plan
        .refused
        .iter()
        .map(|r| RefusalRow(&r.key_a, &r.key_b, r.class.as_str(), &r.reason))
        .collect();
    crate::wire::to_json(&PlanEnvelope {
        cols: &["keep", "absorb", "reason"],
        count: plan.steps.len(),
        scope_info,
        plan: crate::wire::Rows::new(steps),
        refused_cols: &["key_a", "key_b", "class", "reason"],
        refused_count: plan.refused.len(),
        refused: crate::wire::Rows::new(refused),
        see_also: ADJUDICATION_KEY,
    })
}

#[derive(Serialize)]
struct PairRow<'a>(
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    f64,
    &'static str,
    &'a [String],
    f64,
    &'a [String],
);

#[derive(Serialize)]
struct PairsEnvelope<'a> {
    cols: &'static [&'static str],
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope_info: Option<&'a ReportScope>,
    pairs: crate::wire::Rows<PairRow<'a>>,
    see_also: &'static str,
}

pub fn to_wire_json(pairs: &[DupePair]) -> Result<String> {
    to_wire_json_scoped(pairs, None)
}

pub fn to_wire_json_scoped(pairs: &[DupePair], scope_info: Option<&ReportScope>) -> Result<String> {
    let rows = pairs
        .iter()
        .map(|p| {
            PairRow(
                &p.key_a,
                &p.title_a,
                &p.key_b,
                &p.title_b,
                crate::wire::wire_distance(p.distance),
                p.class.as_str(),
                &p.shared_identifiers,
                round4(p.title_jaccard),
                &p.same_mechanism,
            )
        })
        .collect();
    crate::wire::to_json(&PairsEnvelope {
        cols: &[
            "key_a",
            "title_a",
            "key_b",
            "title_b",
            "distance",
            "class",
            "shared_identifiers",
            "title_jaccard",
            "same_mechanism",
        ],
        count: pairs.len(),
        scope_info,
        pairs: crate::wire::Rows::new(rows),
        see_also: ADJUDICATION_KEY,
    })
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
