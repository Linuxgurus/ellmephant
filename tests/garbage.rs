//! #253 — `memory_garbage` nominates, never acts; every number is decomposed; reading writes nothing.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::audience::Reader;
use ellmephant::store::garbage::{self, Args};
use ellmephant::store::{Memory, project};
use rusqlite::{Connection, params};

const DIM: usize = 64;

fn memory(key: &str, body: &str, tags: &[&str], audience: &str) -> Memory {
    let audience = if audience.is_empty() {
        ellmephant::names::Audience::public()
    } else {
        TryInto::<ellmephant::names::Audience>::try_into(audience.to_string()).unwrap()
    };
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        audience,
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

    let report = garbage::find_seen(&conn, &Reader::everything(), &Args::default()).unwrap();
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
    conn.execute(
        "UPDATE memory SET body = 'see [[cited]]' WHERE key IN ('a','b','c')",
        [],
    )
    .unwrap();
    // Re-derive the edges from the bodies (the fixture wrote the bodies after the write path).
    ellmephant::store::links::reparse(&conn).unwrap();
    project::upsert(
        &conn,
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
        Some(&["preloaded".to_string()]),
    )
    .unwrap();

    let report = garbage::find_seen(&conn, &Reader::everything(), &Args::default()).unwrap();
    let keys: Vec<&str> = report.rows.iter().map(|r| r.key.as_str()).collect();
    assert!(!keys.contains(&"voted"), "5 votes is protected: {keys:?}");
    assert!(!keys.contains(&"preloaded"), "in a preload: {keys:?}");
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
    let report = garbage::find_seen(&conn, &Reader::everything(), &args).unwrap();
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

    let plain = garbage::find_seen(&conn, &Reader::everything(), &Args::default()).unwrap();
    assert_eq!(find(&plain, "hygiene-run").class, "undefended");

    let args = Args {
        include_text_classes: true,
        ..Args::default()
    };
    let texted = garbage::find_seen(&conn, &Reader::everything(), &args).unwrap();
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
    let report = garbage::find_seen(&conn, &Reader::everything(), &args).unwrap();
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
    let report = garbage::find_seen(&conn, &Reader::everything(), &args).unwrap();
    assert_eq!(report.total, 3);
    assert_eq!(report.returned, 1);
    assert_eq!(report.rows.len(), 1);
}

#[test]
fn scope_is_the_callers_reader() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    for name in ["stet", "james"] {
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
            params![name],
        )
        .unwrap();
    }
    common::merge_now(
        &conn,
        &embedder,
        &ellmephant::store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("stets-note").unwrap()),
            title: Some("hers".into()),
            body: Some("hers".into()),
            tags: Some(vec!["t".into()]),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            private: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    age(&conn, "stets-note", 60);

    let owner = garbage::find_seen(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
        &Args::default(),
    )
    .unwrap();
    assert_eq!(owner.total, 1);
    let other = garbage::find_seen(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
        &Args::default(),
    )
    .unwrap();
    assert_eq!(
        other.total, 0,
        "another pen's private row is absent, not counted"
    );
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
    let _ = garbage::find_seen(&conn, &Reader::everything(), &Args::default()).unwrap();
    let after: (i64, i64) = conn
        .query_row(
            "SELECT visits, (SELECT count(*) FROM memory_version) FROM memory WHERE key = 'quiet'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn a_hidden_citer_does_not_count_toward_a_visible_rows_degree() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    for name in ["stet", "james"] {
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
            params![name],
        )
        .unwrap();
    }
    add(
        &conn,
        &embedder,
        &memory("mine", "a public fact", &["t"], ""),
    );
    add(
        &conn,
        &embedder,
        &memory("citer", "see [[hidden]]", &["t"], ""),
    );
    let mut hidden = memory("hidden", "hers alone", &["t"], "pen:stet");
    hidden.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    add(&conn, &embedder, &hidden);
    for key in ["p1", "p2", "p3"] {
        let mut citer = memory(key, "see [[mine]]", &["t"], "pen:stet");
        citer.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
        add(&conn, &embedder, &citer);
    }

    let james = garbage::find_seen(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
        &Args::default(),
    )
    .unwrap();
    let mine = find(&james, "mine");
    assert_eq!(
        mine.evidence.as_ref().unwrap().in_links,
        0,
        "three citers james cannot see"
    );
    assert_eq!(mine.components.unlinked, 15.0, "nothing visible cites it");
    let citer = find(&james, "citer");
    assert_eq!(
        citer.evidence.as_ref().unwrap().out_links,
        0,
        "a target james cannot see is not his degree"
    );

    let args = Args {
        min_score: 0.0,
        max_in_links: 3,
        include_protected: true,
        ..Args::default()
    };
    let stet = garbage::find_seen(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
        &args,
    )
    .unwrap();
    assert_eq!(find(&stet, "mine").evidence.as_ref().unwrap().in_links, 3);
    assert_eq!(find(&stet, "citer").evidence.as_ref().unwrap().out_links, 1);
}
