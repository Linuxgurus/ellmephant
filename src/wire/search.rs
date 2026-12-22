use rmcp::schemars;
use serde::Deserialize;
use serde::Serialize;

use crate::search::{Bundle, Hit};
use crate::store::reminisce::ShortTermLeg;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "A hit field a caller can request on `memory_search` (the `fields` selection). `key` is always\nreturned, so naming it here is a harmless no-op."
)]
pub enum Field {
    #[schemars(description = "Slug.")]
    Key,
    #[schemars(description = "Which leg(s) found the row — always returned; naming it is a no-op.")]
    Via,
    #[schemars(description = "Salient line.")]
    Title,
    #[schemars(description = "Attached tags.")]
    Tags,
    #[schemars(description = "Embedded-document length (chars).")]
    Chars,
    #[schemars(description = "Cosine distance (semantic ranking only).")]
    Distance,
    #[schemars(
        description = "BM25 for the lexical leg (lower is better, like distance — a different unit)."
    )]
    Score,
    #[schemars(
        description = "Lifetime `memory_get` count. A fetch counter, not interest: hygiene sweeps increment it."
    )]
    Visits,
    #[schemars(description = "Deliberate upvotes. The only judgement a pen ever recorded.")]
    TimesUseful,
    #[schemars(description = "Row creation timestamp.")]
    Created,
    #[schemars(description = "Row last-write timestamp.")]
    Updated,
    #[schemars(description = "Version snapshots held for this row.")]
    Versions,
    #[schemars(description = "Number of distinct memories that link TO this row.")]
    InLinks,
    #[schemars(
        description = "Number of distinct MEMORY targets this row links to. A `[[prj:…]]` link is a project edge and is not counted — the same memory-only rule as `in_links`."
    )]
    OutLinks,
    #[schemars(description = "Whether a project preloads this row.")]
    InPreload,
}

impl Field {
    pub const ALL: [Field; 15] = [
        Field::Key,
        Field::Via,
        Field::Title,
        Field::Tags,
        Field::Chars,
        Field::Distance,
        Field::Score,
        Field::Visits,
        Field::TimesUseful,
        Field::Created,
        Field::Updated,
        Field::Versions,
        Field::InLinks,
        Field::OutLinks,
        Field::InPreload,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Field::Key => "key",
            Field::Via => "via",
            Field::Title => "title",
            Field::Tags => "tags",
            Field::Chars => "chars",
            Field::Distance => "distance",
            Field::Score => "score",
            Field::Visits => "visits",
            Field::TimesUseful => "times_useful",
            Field::Created => "created",
            Field::Updated => "updated",
            Field::Versions => "versions",
            Field::InLinks => "in_links",
            Field::OutLinks => "out_links",
            Field::InPreload => "in_preload",
        }
    }

    pub fn is_usage(self) -> bool {
        matches!(
            self,
            Field::Visits
                | Field::TimesUseful
                | Field::Created
                | Field::Updated
                | Field::Versions
                | Field::InLinks
                | Field::OutLinks
                | Field::InPreload
        )
    }

    pub fn parse(s: &str) -> Option<Field> {
        Field::ALL.into_iter().find(|f| f.name() == s)
    }
}

#[derive(Debug, Clone)]
pub struct Fields(Vec<Field>);

impl Fields {
    pub fn key_only() -> Self {
        Self::selection(Vec::new())
    }

    pub fn selection(wanted: impl IntoIterator<Item = Field>) -> Self {
        let wanted: Vec<Field> = wanted.into_iter().collect();
        Self(
            Field::ALL
                .into_iter()
                .filter(|f| matches!(f, Field::Key | Field::Via) || wanted.contains(f))
                .collect(),
        )
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.0.iter().map(|f| f.name())
    }

    pub fn wants_usage(&self) -> bool {
        self.0.iter().any(|f| f.is_usage())
    }

    pub fn row(&self, h: &Hit) -> serde_json::Value {
        serde_json::Value::Array(self.0.iter().map(|f| self.value(h, *f)).collect())
    }

    fn value(&self, h: &Hit, f: Field) -> serde_json::Value {
        match f {
            Field::Key => serde_json::json!(h.key),
            Field::Via => serde_json::json!(h.via.name()),
            Field::Title => serde_json::json!(h.title),
            Field::Tags => serde_json::json!(h.tags),
            Field::Chars => serde_json::json!(h.chars),
            Field::Distance => serde_json::json!(h.distance.map(crate::wire::wire_distance)),
            Field::Score => serde_json::json!(h.score),
            Field::Visits => serde_json::json!(h.usage.as_ref().map(|u| u.visits)),
            Field::TimesUseful => serde_json::json!(h.usage.as_ref().map(|u| u.times_useful)),
            Field::Created => serde_json::json!(h.usage.as_ref().map(|u| &u.created)),
            Field::Updated => serde_json::json!(h.usage.as_ref().map(|u| &u.updated)),
            Field::Versions => serde_json::json!(h.usage.as_ref().map(|u| u.versions)),
            Field::InLinks => serde_json::json!(h.usage.as_ref().map(|u| u.in_links)),
            Field::OutLinks => serde_json::json!(h.usage.as_ref().map(|u| u.out_links)),
            Field::InPreload => serde_json::json!(h.usage.as_ref().map(|u| u.in_preload)),
        }
    }
}

#[derive(Serialize)]
struct NeighborRow<'a>(u8, &'a str, &'a str, &'a str, &'a [String], &'a str);

#[derive(Serialize)]
struct SearchMetaDto<'a> {
    max_distance: Option<f64>,
    semantic_candidates: usize,
    lexical_candidates: usize,
    predicates: &'a [String],
    #[serde(skip_serializing_if = "is_false")]
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<usize>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize)]
struct SearchEnvelope<'a> {
    cols: Vec<&'static str>,
    hits: crate::wire::Rows<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    short_term: Option<&'a ShortTermLeg>,
    #[serde(skip_serializing_if = "Option::is_none")]
    semantic: Option<crate::wire::Rows<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lexical: Option<crate::wire::Rows<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    search: Option<SearchMetaDto<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    neighbors: Option<crate::wire::Table<NeighborRow<'a>>>,
}

pub fn to_wire_json(bundle: &Bundle, fields: &Fields) -> crate::error::Result<String> {
    to_wire_json_with_short_term(bundle, fields, None)
}

pub fn to_wire_json_with_short_term(
    bundle: &Bundle,
    fields: &Fields,
    short_term: Option<&ShortTermLeg>,
) -> crate::error::Result<String> {
    let marked = bundle.hits.iter().any(|h| h.superseded_by.is_some())
        || bundle
            .semantic
            .iter()
            .flatten()
            .any(|h| h.superseded_by.is_some())
        || bundle
            .lexical
            .iter()
            .flatten()
            .any(|h| h.superseded_by.is_some());
    let row = |h: &Hit| {
        let mut value = fields.row(h);
        if marked && let serde_json::Value::Array(cells) = &mut value {
            cells.push(serde_json::json!(h.superseded_by));
        }
        value
    };
    let hits = bundle.hits.iter().map(&row).collect();
    let semantic = bundle
        .semantic
        .as_ref()
        .map(|hits| crate::wire::Rows::new(hits.iter().map(&row).collect()));
    let lexical = bundle
        .lexical
        .as_ref()
        .map(|hits| crate::wire::Rows::new(hits.iter().map(&row).collect()));
    let mut cols: Vec<&'static str> = fields.names().collect();
    if marked {
        cols.push("superseded_by");
    }

    let search = bundle.search.as_ref().map(|m| SearchMetaDto {
        max_distance: m.max_distance.map(crate::wire::wire_distance),
        semantic_candidates: m.semantic_candidates,
        lexical_candidates: m.lexical_candidates,
        predicates: &m.predicates,
        truncated: m.truncated,
        total: m.total,
    });

    let neighbors = if bundle.neighbors.is_empty() {
        None
    } else {
        let rows = bundle
            .neighbors
            .iter()
            .map(|n| {
                NeighborRow(
                    n.hop,
                    &n.via,
                    &n.memory.key,
                    &n.memory.title,
                    &n.memory.tags,
                    &n.memory.body,
                )
            })
            .collect();
        Some(crate::wire::Table::new(
            &["hop", "via", "key", "title", "tags", "body"],
            crate::wire::Rows::new(rows),
        ))
    };

    crate::wire::to_json(&SearchEnvelope {
        cols,
        hits: crate::wire::Rows::new(hits),
        short_term,
        semantic,
        lexical,
        search,
        neighbors,
    })
}
