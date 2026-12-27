//! #494 — memory_search/memory_get expose subject_id + subject_key; subject_key filter with
//! legacy fallback and the provisional short-term asymmetry.

mod common;

use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::model::Spec;
use ellmephant::names::{Key, Pen};
use ellmephant::search::{self, Query};
use ellmephant::store::session::Session;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

fn store() -> (tempfile::TempDir, Connection, HashEmbedder) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    let embedder = HashEmbedder::new(DIM);
    (dir, conn, embedder)
}

fn session(paths: &Paths) -> Session {
    paths.ensure().expect("store root");
    let cfg = Config {
        model: HASH_MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    };
    cfg.validate().expect("config");
    let spec = Spec::from_config(&cfg, paths);
    Session::open(paths.clone(), cfg, spec)
        .expect("open session")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn add_memory(
    conn: &Connection,
    embedder: &HashEmbedder,
    key: &str,
    title: &str,
    body: &str,
    subject_key: Option<&str>,
) -> i64 {
    let (id, _) = store::add(
        conn,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            subject_key: subject_key.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("add memory");
    common::settle(conn, embedder);
    id
}

#[test]
fn subject_key_filter_scopes_query_and_hits_expose_subject_fields() {
    let (_d, conn, embedder) = store();
    add_memory(
        &conn,
        &embedder,
        "jane-face",
        "Jane face",
        "alpha face facts",
        Some("jane-doe"),
    );
    add_memory(
        &conn,
        &embedder,
        "jane-health",
        "Jane health",
        "alpha health facts",
        Some("jane-doe"),
    );
    add_memory(
        &conn,
        &embedder,
        "unrelated",
        "Other",
        "alpha other facts",
        None,
    );
    let sid: i64 = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'jane-face'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let q = Query {
        text: Some("alpha".into()),
        subject_key: Some("jane-doe".into()),
        k: 10,
        ..Default::default()
    };
    let bundle = search::run(&conn, Some(&embedder), &q).expect("search");
    let keys: Vec<&str> = bundle.hits.iter().map(|h| h.key.as_str()).collect();
    assert!(keys.contains(&"jane-face"), "{keys:?}");
    assert!(keys.contains(&"jane-health"), "{keys:?}");
    assert!(!keys.contains(&"unrelated"), "{keys:?}");
    for hit in &bundle.hits {
        assert_eq!(hit.subject_key, "jane-doe");
        assert_eq!(hit.subject_id, Some(sid));
    }
}

#[test]
fn legacy_key_fallback_and_unknown_memory_key_returns_empty() {
    let (_d, conn, embedder) = store();
    add_memory(
        &conn,
        &embedder,
        "jane-face",
        "Jane face",
        "face facts",
        Some("jane-doe"),
    );
    add_memory(
        &conn,
        &embedder,
        "jane-health",
        "Jane health",
        "health facts",
        Some("jane-doe"),
    );
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-row', 'Legacy row', 'legacy body')",
        [],
    )
    .unwrap();

    // Queryless listing for an existing subject returns every row attached to that subject.
    let q = Query {
        subject_key: Some("jane-doe".into()),
        k: 10,
        ..Default::default()
    };
    let bundle = search::run(&conn, Some(&embedder), &q).expect("search");
    let keys: Vec<&str> = bundle.hits.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys.len(), 2, "{keys:?}");
    assert!(bundle.hits.iter().all(|h| h.subject_key == "jane-doe"));

    // Legacy row: subject_id null, matched by memory.key raw equality; subject_key falls back to key.
    let q = Query {
        subject_key: Some("legacy-row".into()),
        k: 10,
        ..Default::default()
    };
    let bundle = search::run(&conn, Some(&embedder), &q).expect("search");
    assert_eq!(bundle.hits.len(), 1);
    let hit = &bundle.hits[0];
    assert_eq!(hit.key, "legacy-row");
    assert_eq!(hit.subject_id, None);
    assert_eq!(hit.subject_key, "legacy-row");

    // Unknown memory-side key returns empty (never the whole store).
    let q = Query {
        subject_key: Some("does-not-exist".into()),
        k: 10,
        ..Default::default()
    };
    let bundle = search::run(&conn, Some(&embedder), &q).expect("search");
    assert!(bundle.hits.is_empty(), "{:?}", bundle.hits);
}

#[test]
fn memory_get_serialization_exposes_subject_id_and_subject_key_with_legacy_fallback() {
    let (_d, conn, embedder) = store();
    let mid = add_memory(
        &conn,
        &embedder,
        "jane-face",
        "Jane face",
        "face facts",
        Some("jane-doe"),
    );
    let sid: i64 = conn
        .query_row("SELECT subject_id FROM memory WHERE id = ?1", [mid], |r| {
            r.get(0)
        })
        .unwrap();
    let mem = store::get(&conn, "jane-face").unwrap().expect("row");
    assert_eq!(mem.subject_id, Some(sid));
    assert_eq!(mem.subject_key.as_deref(), Some("jane-doe"));
    let json = serde_json::to_value(&mem).unwrap();
    assert_eq!(json["subject_id"], sid);
    assert_eq!(json["subject_key"], "jane-doe");

    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-row', 'Legacy', 'body')",
        [],
    )
    .unwrap();
    let legacy = store::get(&conn, "legacy-row").unwrap().expect("legacy");
    assert_eq!(legacy.subject_id, None);
    assert_eq!(legacy.subject_key.as_deref(), Some("legacy-row"));
    let json = serde_json::to_value(&legacy).unwrap();
    assert!(json["subject_id"].is_null());
    assert_eq!(json["subject_key"], "legacy-row");
}

#[test]
fn provisional_unknown_key_returns_its_own_queued_rows_and_scopes_text_matches() {
    let (dir, conn, embedder) = store();
    let paths = Paths::from_root(dir.path());
    let pen = Pen::new("stet").expect("pen");
    let facts = vec!["queued alpha fact".to_string()];
    // New subject key (no subject row yet): memory side unknown -> empty, provisional side returns it.
    let ids = store::short_term::learn(&conn, "brand-new-subject", &facts, &[], &[], &pen, None)
        .expect("learn");
    add_memory(
        &conn,
        &embedder,
        "jane-face",
        "Jane face",
        "jane alpha facts",
        Some("jane-doe"),
    );
    let jane_ids = store::short_term::learn(
        &conn,
        "jane-doe",
        &["jane queued alpha fact".to_string()],
        &[],
        &[],
        &pen,
        None,
    )
    .expect("learn jane");
    store::short_term::learn(
        &conn,
        "other-subject",
        &["alpha from another subject".to_string()],
        &[],
        &[],
        &pen,
        None,
    )
    .expect("learn other");

    let s = session(&paths);

    // Queryless subject_key: memory side empty (unknown key), provisional owns the queued rows.
    let q = Query {
        subject_key: Some("brand-new-subject".into()),
        k: 10,
        ..Default::default()
    };
    let (bundle, leg) = s.search_with_short_term(&q).expect("search");
    assert!(bundle.hits.is_empty(), "unknown key empty on memory side");
    let leg = leg.expect("provisional rows returned");
    assert_eq!(leg.items.len(), 1);
    assert_eq!(leg.items[0].id, ids[0]);
    assert_eq!(leg.items[0].subject_key, "brand-new-subject");
    assert_eq!(leg.items[0].subject_id, None);

    // Text query + subject_key: long-term scoped to jane-doe; provisional scoped to the same key.
    let q = Query {
        text: Some("alpha".into()),
        subject_key: Some("jane-doe".into()),
        k: 10,
        ..Default::default()
    };
    let (bundle, leg) = s.search_with_short_term(&q).expect("search");
    let hit_keys: Vec<&str> = bundle.hits.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(hit_keys, vec!["jane-face"], "{hit_keys:?}");
    let leg = leg.expect("provisional leg");
    let ids: Vec<i64> = leg.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![jane_ids[0]], "only the jane-doe queued row");
}
