//! #253 — `memory_garbage` nominates, never acts; every number is decomposed; reading writes nothing.

use crate::common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::Memory;
use ellmephant::store::garbage::{self, Args};
use rusqlite::{Connection, params};

const DIM: usize = 64;

fn memory(key: &str, body: &str, tags: &[&str], _audience: &str) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn add(conn: &Connection, embedder: &HashEmbedder, mem: &Memory) {
    common::add_now(conn, embedder, mem).expect("add");
}

fn age(conn: &Connection, key: &str, days: i64) {
    conn.execute(
        "UPDATE memory SET created = datetime('now', ?2) WHERE key = ?1",
        params![key, format!("-{days} days")],
    )
    .expect("age");
}

fn find<'a>(report: &'a garbage::Report, key: &str) -> &'a garbage::Row {
    report
        .rows
        .iter()
        .find(|r| r.key == key)
        .unwrap_or_else(|| {
            panic!(
                "{key} in {:?}",
                report.rows.iter().map(|r| &r.key).collect::<Vec<_>>()
            )
        })
}

#[test]
fn an_undefended_old_row_is_nominated_with_a_decomposed_score() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        &memory("lonely", "short note", &["t"], ""),
    );
    age(&conn, "lonely", 100);

    let report = garbage::find(&conn, &Args::default()).unwrap();
    let row = find(&report, "lonely");
    assert_eq!(row.class, "undefended");
    assert_eq!(row.likely_verb, "relink");
    let c = &row.components;
    let sum = c.age
        + c.silence
        + c.unlinked
        + c.no_outbound
        + c.isolated
        + c.unmaintained
        + c.untagged
        + c.text;
    assert!((sum.min(100.0) - row.score).abs() < 0.11, "{row:?}");
    assert_eq!(c.silence, 20.0);
    assert_eq!(c.unlinked, 15.0);
    assert_eq!(c.isolated, 10.0);
    assert_eq!(c.unmaintained, 10.0);
    assert!((c.age - (0.3 * 79.0)).abs() < 0.01);
    let ev = row.evidence.as_ref().expect("evidence");
    assert_eq!(ev.visits, 0);
}

#[test]
fn protected_rows_are_excluded_until_asked_for() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        &memory("voted", "a durable fact", &["t"], ""),
    );
    conn.execute("UPDATE memory SET times_useful = 5 WHERE key = 'voted'", [])
        .unwrap();
    add(
        &conn,
        &embedder,
        &memory("cited", "a referenced law", &["t"], ""),
    );
    add(
        &conn,
        &embedder,
        &memory("preloaded", "a session start", &["t"], ""),
    );
    add(&conn, &embedder, &memory("a", "cites cited", &["t"], ""));
    add(
        &conn,
        &embedder,
        &memory("b", "cites cited too", &["t"], ""),
    );
    add(&conn, &embedder, &memory("c", "and again", &["t"], ""));
    let cited_id: i64 = conn
        .query_row("SELECT id FROM memory WHERE key = 'cited'", [], |r| {
            r.get(0)
        })
        .unwrap();
    for key in ["a", "b", "c"] {
        let id: i64 = conn
            .query_row("SELECT id FROM memory WHERE key = ?1", [key], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
             VALUES (min(?1, ?2), max(?1, ?2), 'extends', 'tester', datetime('now'))",
            params![id, cited_id],
        )
        .unwrap();
    }
    let report = garbage::find(&conn, &Args::default()).unwrap();
    let keys: Vec<&str> = report.rows.iter().map(|r| r.key.as_str()).collect();
    assert!(!keys.contains(&"voted"), "5 votes is protected: {keys:?}");
    assert!(
        !keys.contains(&"cited"),
        "3 inbound links is protected by default: {keys:?}"
    );

    let args = Args {
        min_score: 0.0,
        max_in_links: 3,
        max_votes: 5,
        include_protected: true,
        ..Args::default()
    };
    let report = garbage::find(&conn, &args).unwrap();
    let keys: Vec<&str> = report.rows.iter().map(|r| r.key.as_str()).collect();
    assert!(keys.contains(&"cited"), "{keys:?}");
    assert!(keys.contains(&"voted"), "{keys:?}");
    assert!(keys.contains(&"preloaded"), "{keys:?}");
}

#[test]
fn text_classes_are_off_by_default_and_guarded_when_on() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        &memory("hygiene-run", "a log of a sweep", &["t"], ""),
    );

    let plain = garbage::find(&conn, &Args::default()).unwrap();
    assert_eq!(find(&plain, "hygiene-run").class, "undefended");

    let args = Args {
        include_text_classes: true,
        ..Args::default()
    };
    let texted = garbage::find(&conn, &args).unwrap();
    let row = find(&texted, "hygiene-run");
    assert_eq!(row.class, "record");
    assert_eq!(row.likely_verb, "delete");
    assert_eq!(row.components.text, 15.0);

    // A vote removes the guard, so the same shape is no longer a text-class conviction.
    conn.execute(
        "UPDATE memory SET times_useful = 1 WHERE key = 'hygiene-run'",
        [],
    )
    .unwrap();
    let args = Args {
        include_text_classes: true,
        max_votes: 1,
        min_score: 0.0,
        ..Args::default()
    };
    let report = garbage::find(&conn, &args).unwrap();
    let row = find(&report, "hygiene-run");
    assert_eq!(row.class, "isolated");
    assert_eq!(row.components.text, 0.0);
}

#[test]
fn limit_is_applied_after_filtering_and_total_is_truthful() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    for key in ["one", "two", "three"] {
        add(&conn, &embedder, &memory(key, "undefended", &["t"], ""));
        age(&conn, key, 60);
    }

    let args = Args {
        limit: 1,
        ..Args::default()
    };
    let report = garbage::find(&conn, &args).unwrap();
    assert_eq!(report.total, 3);
    assert_eq!(report.returned, 1);
    assert_eq!(report.rows.len(), 1);
}

#[test]
fn finding_does_not_write_a_visit_or_a_version() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, &memory("quiet", "a note", &["t"], ""));
    age(&conn, "quiet", 60);
    let before: (i64, i64) = conn
        .query_row(
            "SELECT visits, (SELECT count(*) FROM memory_version) FROM memory WHERE key = 'quiet'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let _ = garbage::find(&conn, &Args::default()).unwrap();
    let after: (i64, i64) = conn
        .query_row(
            "SELECT visits, (SELECT count(*) FROM memory_version) FROM memory WHERE key = 'quiet'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(before, after);
}
