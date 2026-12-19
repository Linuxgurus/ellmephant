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

fn assert_pinned(
    conn: &Connection,
    embedder: &HashEmbedder,
    reader: &Reader,
    query: &Query,
    bundle: &str,
    wire: &str,
) {
    let got = search::run(conn, Some(embedder), reader, query).expect("run");
    assert_eq!(serde_json::to_string(&got).expect("bundle json"), bundle);
    assert_eq!(
        to_wire_json(&got, &Fields::selection(Field::ALL)).expect("wire"),
        wire
    );
}

#[test]
fn the_fixture_matrix_is_byte_identical() {
    let (_dir, conn, embedder) = fixture();
    let reader = Reader::everything();
    assert_pinned(
        &conn,
        &embedder,
        &reader,
        &q(Some("zebra calculus"), None, false),
        r#"{"semantic":[{"key":"semantic-row","title":"semantic-row","chars":47,"via":"semantic","distance":1.0},{"key":"both-row","title":"both-row","chars":37,"via":"semantic","distance":1.0}],"lexical":[],"hits":[{"key":"semantic-row","title":"semantic-row","chars":47,"via":"semantic","distance":1.0},{"key":"both-row","title":"both-row","chars":37,"via":"semantic","distance":1.0}],"search":{"max_distance":null,"semantic_candidates":2,"lexical_candidates":0}}"#,
        r#"{"cols":["key","via","title","tags","chars","distance","score","visits","times_useful","created","updated","versions","in_links","out_links","in_preload"],"hits":[
["semantic-row","semantic","semantic-row",[],47,1.0,null,null,null,null,null,null,null,null,null],
["both-row","semantic","both-row",[],37,1.0,null,null,null,null,null,null,null,null,null]
],"semantic":[
["semantic-row","semantic","semantic-row",[],47,1.0,null,null,null,null,null,null,null,null,null],
["both-row","semantic","both-row",[],37,1.0,null,null,null,null,null,null,null,null,null]
],"lexical":[],"search":{"max_distance":null,"semantic_candidates":2,"lexical_candidates":0,"predicates":[]}}"#,
    );
    assert_pinned(
        &conn,
        &embedder,
        &reader,
        &q(Some("alpha"), Some(0.0), false),
        r#"{"semantic":[],"lexical":[{"key":"both-row","title":"both-row","chars":37,"via":"lexical","score":-1e-6},{"key":"lexical-row","title":"lexical-row","chars":43,"via":"lexical","score":-1e-6}],"hits":[{"key":"both-row","title":"both-row","chars":37,"via":"lexical","score":-1e-6},{"key":"lexical-row","title":"lexical-row","chars":43,"via":"lexical","score":-1e-6}],"search":{"max_distance":0.0,"semantic_candidates":0,"lexical_candidates":2}}"#,
        r#"{"cols":["key","via","title","tags","chars","distance","score","visits","times_useful","created","updated","versions","in_links","out_links","in_preload"],"hits":[
["both-row","lexical","both-row",[],37,null,-1e-6,null,null,null,null,null,null,null,null],
["lexical-row","lexical","lexical-row",[],43,null,-1e-6,null,null,null,null,null,null,null,null]
],"semantic":[],"lexical":[
["both-row","lexical","both-row",[],37,null,-1e-6,null,null,null,null,null,null,null,null],
["lexical-row","lexical","lexical-row",[],43,null,-1e-6,null,null,null,null,null,null,null,null]
],"search":{"max_distance":0.0,"semantic_candidates":0,"lexical_candidates":2,"predicates":[]}}"#,
    );
    assert_pinned(
        &conn,
        &embedder,
        &reader,
        &q(Some("alpha shared marker"), None, false),
        r#"{"semantic":[{"key":"both-row","title":"both-row","chars":37,"via":"both","distance":0.34534636,"score":-3e-6},{"key":"semantic-row","title":"semantic-row","chars":47,"via":"semantic","distance":0.7817821}],"lexical":[{"key":"both-row","title":"both-row","chars":37,"via":"both","score":-3e-6},{"key":"lexical-row","title":"lexical-row","chars":43,"via":"lexical","score":-3e-6}],"hits":[{"key":"both-row","title":"both-row","chars":37,"via":"both","distance":0.34534636,"score":-3e-6},{"key":"semantic-row","title":"semantic-row","chars":47,"via":"semantic","distance":0.7817821},{"key":"lexical-row","title":"lexical-row","chars":43,"via":"lexical","score":-3e-6}],"search":{"max_distance":null,"semantic_candidates":2,"lexical_candidates":2}}"#,
        r#"{"cols":["key","via","title","tags","chars","distance","score","visits","times_useful","created","updated","versions","in_links","out_links","in_preload"],"hits":[
["both-row","both","both-row",[],37,0.3453,-3e-6,null,null,null,null,null,null,null,null],
["semantic-row","semantic","semantic-row",[],47,0.7818,null,null,null,null,null,null,null,null,null],
["lexical-row","lexical","lexical-row",[],43,null,-3e-6,null,null,null,null,null,null,null,null]
],"semantic":[
["both-row","both","both-row",[],37,0.3453,-3e-6,null,null,null,null,null,null,null,null],
["semantic-row","semantic","semantic-row",[],47,0.7818,null,null,null,null,null,null,null,null,null]
],"lexical":[
["both-row","both","both-row",[],37,null,-3e-6,null,null,null,null,null,null,null,null],
["lexical-row","lexical","lexical-row",[],43,null,-3e-6,null,null,null,null,null,null,null,null]
],"search":{"max_distance":null,"semantic_candidates":2,"lexical_candidates":2,"predicates":[]}}"#,
    );
    assert_pinned(
        &conn,
        &embedder,
        &reader,
        &q(Some("no such words"), Some(0.0), false),
        r#"{"semantic":[],"lexical":[],"hits":[],"search":{"max_distance":0.0,"semantic_candidates":0,"lexical_candidates":0}}"#,
        r#"{"cols":["key","via","title","tags","chars","distance","score","visits","times_useful","created","updated","versions","in_links","out_links","in_preload"],"hits":[],"semantic":[],"lexical":[],"search":{"max_distance":0.0,"semantic_candidates":0,"lexical_candidates":0,"predicates":[]}}"#,
    );
    assert_pinned(
        &conn,
        &embedder,
        &reader,
        &q(None, None, false),
        r#"{"hits":[{"key":"both-row","title":"both-row","chars":37,"via":"listing"},{"key":"lexical-row","title":"lexical-row","chars":43,"via":"listing"},{"key":"semantic-row","title":"semantic-row","chars":47,"via":"listing"}],"search":{"max_distance":null,"semantic_candidates":0,"lexical_candidates":0}}"#,
        r#"{"cols":["key","via","title","tags","chars","distance","score","visits","times_useful","created","updated","versions","in_links","out_links","in_preload"],"hits":[
["both-row","listing","both-row",[],37,null,null,null,null,null,null,null,null,null,null],
["lexical-row","listing","lexical-row",[],43,null,null,null,null,null,null,null,null,null,null],
["semantic-row","listing","semantic-row",[],47,null,null,null,null,null,null,null,null,null,null]
],"search":{"max_distance":null,"semantic_candidates":0,"lexical_candidates":0,"predicates":[]}}"#,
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
