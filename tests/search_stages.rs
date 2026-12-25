mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Key;
use ellmephant::search::{self, MatchMode, Query};
use ellmephant::store::Memory;
use ellmephant::store::audience::Reader;
use ellmephant::wire::search::{Field, Fields, to_wire_json};
use rusqlite::Connection;

const DIM: usize = 64;

fn mem(key: &str, body: &str) -> Memory {
    Memory {
        key: Key::slug(key),
        title: key.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

fn q(text: Option<&str>, max_distance: Option<f32>, semantic_only: bool) -> Query {
    Query {
        text: text.map(str::to_string),
        pattern: None,
        mode: MatchMode::Literal,
        k: 10,
        max_distance,
        semantic_only,
        expand: 0,
        tags: Vec::new(),
        min_chars: None,
        max_chars: None,
        created_after: None,
        created_before: None,
        updated_after: None,
        updated_before: None,
        key: None,
        key_prefix: false,
        orphans: false,
        untagged: false,
        title: None,
        status: None,
        ..Query::default()
    }
}

fn fixture() -> (tempfile::TempDir, Connection, HashEmbedder) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    common::add_now(&conn, &embedder, &mem("both-row", "alpha shared marker")).expect("add");
    common::add_now(
        &conn,
        &embedder,
        &mem("semantic-row", "quiet unrelated prose"),
    )
    .expect("add");
    ellmephant::store::add(&conn, &mem("lexical-row", "alpha shared marker")).expect("add");
    (dir, conn, embedder)
}

const ALL_COLS: [&str; 14] = [
    "key",
    "via",
    "title",
    "tags",
    "chars",
    "distance",
    "score",
    "visits",
    "times_useful",
    "created",
    "updated",
    "versions",
    "in_links",
    "out_links",
];

fn keys(rows: &[ellmephant::search::Hit]) -> Vec<&str> {
    rows.iter().map(|h| h.key.as_str()).collect()
}

#[allow(clippy::too_many_arguments)]
fn assert_matrix(
    conn: &Connection,
    embedder: &HashEmbedder,
    reader: &Reader,
    query: &Query,
    hits: &[(&str, &str)],
    semantic: Option<&[&str]>,
    lexical: Option<&[&str]>,
    max_distance: Option<f64>,
    semantic_candidates: u64,
    lexical_candidates: u64,
) {
    let got = search::run(conn, Some(embedder), reader, query).expect("run");
    assert_eq!(
        got.hits.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
        hits.iter().map(|(key, _)| *key).collect::<Vec<_>>()
    );
    assert_eq!(
        got.semantic.as_ref().map(|rows| keys(rows)).as_deref(),
        semantic
    );
    assert_eq!(
        got.lexical.as_ref().map(|rows| keys(rows)).as_deref(),
        lexical
    );
    let meta = got.search.as_ref().expect("search meta");
    assert!(!meta.truncated);
    assert_eq!(meta.semantic_candidates as u64, semantic_candidates);
    assert_eq!(meta.lexical_candidates as u64, lexical_candidates);

    let wire = to_wire_json(&got, &Fields::selection(Field::ALL)).expect("wire");
    let wire: serde_json::Value = serde_json::from_str(&wire).expect("wire json");
    assert_eq!(
        wire["cols"],
        serde_json::json!(ALL_COLS),
        "wire cols keep their exact order"
    );
    let rows = wire["hits"].as_array().expect("hits");
    assert_eq!(rows.len(), hits.len());
    for (row, (key, via)) in rows.iter().zip(hits) {
        assert_eq!(row[0], serde_json::json!(key));
        assert_eq!(row[1], serde_json::json!(via));
        assert!(row[4].as_u64().is_some_and(|chars| chars > 0));
    }
    let wire_search = &wire["search"];
    assert_eq!(wire_search["max_distance"], serde_json::json!(max_distance));
    assert_eq!(
        wire_search["semantic_candidates"],
        serde_json::json!(semantic_candidates)
    );
    assert_eq!(
        wire_search["lexical_candidates"],
        serde_json::json!(lexical_candidates)
    );
    assert_eq!(wire_search["predicates"], serde_json::json!([]));
    assert!(wire_search.get("truncated").is_none());
    for (name, expected) in [("semantic", semantic), ("lexical", lexical)] {
        match expected {
            Some(keys) => {
                let rows = wire[name].as_array().expect("leg array");
                let actual: Vec<&str> = rows
                    .iter()
                    .map(|row| row[0].as_str().expect("key"))
                    .collect();
                assert_eq!(actual, keys, "{name} leg membership");
            }
            None => assert!(wire.get(name).is_none(), "{name} leg absent"),
        }
    }
}

#[test]
fn the_fixture_matrix_keeps_its_structural_contract() {
    let (_dir, conn, embedder) = fixture();
    let reader = Reader::everything();
    assert_matrix(
        &conn,
        &embedder,
        &reader,
        &q(Some("zebra calculus"), None, false),
        &[("semantic-row", "semantic"), ("both-row", "semantic")],
        Some(&["semantic-row", "both-row"]),
        Some(&[]),
        None,
        2,
        0,
    );
    assert_matrix(
        &conn,
        &embedder,
        &reader,
        &q(Some("alpha"), Some(0.0), false),
        &[("both-row", "lexical"), ("lexical-row", "lexical")],
        Some(&[]),
        Some(&["both-row", "lexical-row"]),
        Some(0.0),
        0,
        2,
    );
    assert_matrix(
        &conn,
        &embedder,
        &reader,
        &q(Some("alpha shared marker"), None, false),
        &[
            ("both-row", "both"),
            ("semantic-row", "semantic"),
            ("lexical-row", "lexical"),
        ],
        Some(&["both-row", "semantic-row"]),
        Some(&["both-row", "lexical-row"]),
        None,
        2,
        2,
    );
    assert_matrix(
        &conn,
        &embedder,
        &reader,
        &q(Some("no such words"), Some(0.0), false),
        &[],
        Some(&[]),
        Some(&[]),
        Some(0.0),
        0,
        0,
    );
    assert_matrix(
        &conn,
        &embedder,
        &reader,
        &q(None, None, false),
        &[
            ("both-row", "listing"),
            ("lexical-row", "listing"),
            ("semantic-row", "listing"),
        ],
        None,
        None,
        None,
        0,
        0,
    );
}

#[test]
fn semantic_only_filters_the_leg_arrays_before_fusion_and_the_cut() {
    let (_dir, conn, embedder) = fixture();
    let reader = Reader::everything();
    let query = q(Some("alpha shared marker"), None, true);
    let bundle = search::run(&conn, Some(&embedder), &reader, &query).expect("run");
    assert_eq!(
        bundle
            .semantic
            .as_ref()
            .expect("semantic leg ran")
            .iter()
            .map(|h| h.key.as_str())
            .collect::<Vec<_>>(),
        ["both-row", "semantic-row"]
    );
    let lexical = bundle.lexical.as_ref().expect("lexical leg ran");
    assert_eq!(
        lexical.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
        ["both-row"],
        "the lexical array descends from the semantic_only-filtered union: {:?}",
        lexical.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
}

#[test]
fn predicates_filter_the_leg_arrays_to_the_same_set_as_hits() {
    let (_dir, conn, embedder) = fixture();
    let reader = Reader::everything();
    let mut query = q(Some("alpha shared marker"), None, false);
    query.key = Some("both-row".into());
    let bundle = search::run(&conn, Some(&embedder), &reader, &query).expect("run");
    for (name, rows) in [
        ("hits", &bundle.hits),
        ("semantic", bundle.semantic.as_ref().expect("semantic")),
        ("lexical", bundle.lexical.as_ref().expect("lexical")),
    ] {
        assert!(
            rows.iter().all(|h| h.key == "both-row"),
            "`{name}` leaked a row the predicate excludes: {:?}",
            rows.iter().map(|h| &h.key).collect::<Vec<_>>()
        );
    }
}
