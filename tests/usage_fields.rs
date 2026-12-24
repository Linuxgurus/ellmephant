//! #273 — usage and degree are readable through `memory_search`, both as fields and as
//! predicates, and reading them does not write to `visits`.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::search::{self, Query};
use ellmephant::store::{Memory, Patch, project};
use ellmephant::wire::search::{Field, Fields, to_wire_json};
use rusqlite::Connection;

const DIM: usize = 64;

fn memory(key: &str, body: &str, tags: &[&str]) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn query(k: usize) -> Query {
    Query {
        k,
        ..Query::default()
    }
}

fn find<'a>(bundle: &'a search::Bundle, key: &str) -> &'a search::Hit {
    bundle
        .hits
        .iter()
        .find(|h| h.key == key)
        .unwrap_or_else(|| {
            panic!(
                "{key} in {:?}",
                bundle.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
            )
        })
}

fn seed(conn: &Connection, embedder: &HashEmbedder) {
    // alpha cites beta; gamma is isolated; a project preloads gamma.
    common::add_now(conn, embedder, &memory("alpha", "see [[beta]]", &[])).unwrap();
    common::add_now(
        conn,
        embedder,
        &memory("beta", "the target of a link", &["t"]),
    )
    .unwrap();
    common::add_now(conn, embedder, &memory("gamma", "nothing points here", &[])).unwrap();

    conn.execute("UPDATE memory SET times_useful = 1 WHERE key = 'gamma'", [])
        .unwrap();

    let patch = Patch {
        keep_until: None,
        key: Some(TryInto::<ellmephant::names::Key>::try_into("beta").unwrap()),
        body: Some("the target of a link, rewritten".into()),
        acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
        ..Patch::default()
    };
    common::merge_now(conn, embedder, &patch).unwrap();

    project::upsert(
        conn,
        &project::Project {
            key: "p".into(),
            title: "p".into(),
            goal: String::new(),
            state: String::new(),
            status: "todo".into(),
            owner: Vec::new(),
            tags: Vec::new(),
            created: String::new(),
            updated: String::new(),
            start_date: String::new(),
            end_date: String::new(),
            ..Default::default()
        },
        Some(&["gamma".to_string()]),
    )
    .unwrap();
}

#[test]
fn fields_report_usage_degree_versions_and_preload() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder);

    let mut q = query(10);
    q.usage = true;
    let bundle = search::run(&conn, Some(&embedder), &reader(), &q).unwrap();

    let alpha = find(&bundle, "alpha").usage.as_ref().expect("usage");
    assert_eq!(alpha.out_links, 1, "alpha cites beta");
    assert_eq!(alpha.in_links, 0);
    assert_eq!(alpha.versions, 0);

    let beta = find(&bundle, "beta").usage.as_ref().expect("usage");
    assert_eq!(beta.in_links, 1, "alpha cites beta");
    assert_eq!(beta.out_links, 0);
    assert!(beta.versions >= 1, "the rewrite left a version");

    let gamma = find(&bundle, "gamma").usage.as_ref().expect("usage");
    assert_eq!(gamma.times_useful, 1);
    assert!(gamma.in_preload);
    assert_eq!(gamma.in_links, 0);
    assert_eq!(gamma.out_links, 0);
    assert_eq!(gamma.versions, 0);
}

#[test]
fn wire_carries_the_requested_columns() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder);

    let fields = Fields::selection([
        Field::InLinks,
        Field::OutLinks,
        Field::TimesUseful,
        Field::InPreload,
    ]);
    let mut q = query(10);
    q.usage = true;
    let bundle = search::run(&conn, Some(&embedder), &reader(), &q).unwrap();
    let json = to_wire_json(&bundle, &fields).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let cols: Vec<&str> = doc["cols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(cols.contains(&"in_links"));
    assert!(cols.contains(&"out_links"));
    let i_key = cols.iter().position(|c| *c == "key").unwrap();
    let i_in = cols.iter().position(|c| *c == "in_links").unwrap();
    let i_out = cols.iter().position(|c| *c == "out_links").unwrap();
    let row = doc["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[i_key] == "alpha")
        .expect("alpha row");
    assert_eq!(row[i_in], 0);
    assert_eq!(row[i_out], 1);
}

#[test]
fn predicates_use_the_tables_and_compose() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder);

    let keys = |q: &Query| -> Vec<String> {
        let mut keys: Vec<String> = search::run(&conn, Some(&embedder), &reader(), q)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| h.key)
            .collect();
        keys.sort();
        keys
    };

    let mut q = query(50);
    q.never_voted = true;
    assert_eq!(keys(&q), vec!["alpha", "beta"]);

    let mut q = query(50);
    q.max_in_links = Some(0);
    assert_eq!(keys(&q), vec!["alpha", "gamma"]);

    let mut q = query(50);
    q.min_in_links = Some(1);
    assert_eq!(keys(&q), vec!["beta"]);

    let mut q = query(50);
    q.in_preload = true;
    assert_eq!(keys(&q), vec!["gamma"]);

    let mut q = query(50);
    q.never_edited = true;
    q.max_out_links = Some(0);
    assert_eq!(keys(&q), vec!["gamma"]);

    let mut q = query(50);
    q.min_age_days = Some(1);
    assert!(keys(&q).is_empty(), "all three rows were just written");
}

#[test]
fn asking_for_usage_does_not_count_a_visit() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder);
    conn.execute("UPDATE memory SET visits = 7 WHERE key = 'alpha'", [])
        .unwrap();

    let mut q = query(10);
    q.usage = true;
    let bundle = search::run(&conn, Some(&embedder), &reader(), &q).unwrap();
    assert_eq!(find(&bundle, "alpha").usage.as_ref().unwrap().visits, 7);

    let visits: i64 = conn
        .query_row("SELECT visits FROM memory WHERE key = 'alpha'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(visits, 7, "a read field must not write the counter");
}

#[test]
fn a_predicate_narrows_instead_of_widening() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder);

    let mut q = query(50);
    q.never_voted = true;
    q.max_out_links = Some(0);
    let keys: Vec<String> = search::run(&conn, Some(&embedder), &reader(), &q)
        .unwrap()
        .hits
        .into_iter()
        .map(|h| h.key)
        .collect();
    assert_eq!(
        keys,
        vec!["beta"],
        "alpha has an outbound edge, gamma is voted"
    );
}

fn reader() -> ellmephant::store::audience::Reader {
    ellmephant::store::audience::Reader::everything()
}

#[test]
fn a_predicate_only_listing_is_capped_and_says_so() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    for i in 0..25 {
        let key = format!("row-{i:02}");
        common::add_now(&conn, &embedder, &memory(&key, "undefended", &["t"])).unwrap();
    }

    let mut q = query(10);
    q.never_voted = true;
    let bundle = search::run(&conn, Some(&embedder), &reader(), &q).unwrap();
    assert_eq!(
        bundle.hits.len(),
        10,
        "the cap binds on a predicate-only listing"
    );
    let meta = bundle.search.expect("search meta");
    assert!(meta.truncated);
    assert_eq!(meta.total, Some(25));
}
