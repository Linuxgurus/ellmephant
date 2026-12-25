use ellmephant::names::{Key, Pen};
mod common;

use common::temp_store;

use ellmephant::embed::HashEmbedder;
use ellmephant::store::{self, Memory};

const DIM: usize = 8;

fn add(conn: &rusqlite::Connection, embedder: &HashEmbedder, key: &str, author: &str, body: &str) {
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: format!("the subject of {key}"),
        body: body.to_string(),
        asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(author.to_string()).unwrap()),
        ..Default::default()
    };
    common::add_now(conn, embedder, &mem).expect("add memory");
}

fn body_of(conn: &rusqlite::Connection, key: &str) -> String {
    store::get(conn, key).unwrap().expect("row").body
}

#[test]
fn one_call_appends_one_line_and_keeps_a_version() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "subject", "cline", "the first fact");

    let out = store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "  and the second  ",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");
    assert!(out.appended);
    assert_eq!(out.line, "and the second");
    assert_eq!(out.version, Some(1), "the state it replaced is history");
    assert_eq!(body_of(&conn, "subject"), "the first fact\nand the second");

    let versions: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_version WHERE type = 'memory' AND key = 'subject'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(versions, 1);
}

#[test]
fn the_same_line_twice_is_a_retry_not_a_second_fact() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "subject", "cline", "the fact");

    let once = store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "another fact",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");
    assert!(once.appended);
    let twice = store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "another   fact",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");
    assert!(!twice.appended, "a retry writes nothing");
    assert_eq!(twice.version, None);
    assert_eq!(body_of(&conn, "subject"), "the fact\nanother fact");
}

#[test]
fn a_missing_key_is_refused_and_names_upsert() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let err = store::append::append(
        &conn,
        &Key::new("no-such-subject").unwrap(),
        "a line",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect_err("refused");
    let text = format!("{err}");
    assert!(text.contains("memory_upsert"), "{text}");
    assert!(text.to_lowercase().contains("continue"), "{text}");
    assert!(
        store::get(&conn, "no-such-subject").unwrap().is_none(),
        "no row was created"
    );
}

#[test]
fn two_lines_in_one_call_are_refused() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "subject", "cline", "the fact");
    let err = store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "one\nanother",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect_err("refused");
    assert!(format!("{err}").contains("ONE line"), "{err}");
    assert!(
        store::append::append(
            &conn,
            &Key::new("subject").unwrap(),
            "   ",
            Some(&Pen::new("cline").unwrap()),
            false
        )
        .is_err(),
        "empty refused"
    );
}

#[test]
fn it_cannot_change_the_title_tags_or_audience() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "subject", "cline", "the fact");
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("subject").unwrap()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
            tags: Some(vec!["rules".into()]),
            audience: Some(TryInto::<ellmephant::names::Audience>::try_into("pen:cline").unwrap()),
            ..Default::default()
        },
    )
    .expect("tag + audience");

    store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "one more fact",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");

    let mem = store::get(&conn, "subject").unwrap().expect("row");
    assert_eq!(mem.title, "the subject of subject");
    assert_eq!(mem.tags, vec!["rules".to_string()]);
    assert_eq!(mem.audience, "pen:cline");
    assert_eq!(
        mem.edited_by.as_deref(),
        Some("cline"),
        "the append is named"
    );
}

#[test]
fn a_peer_may_not_append_to_another_pens_row() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    for (name, parent) in [
        ("estate", None),
        ("james", Some("estate")),
        ("stet", Some("james")),
        ("cline", Some("james")),
    ] {
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
            rusqlite::params![name, parent],
        )
        .expect("seed pen");
    }
    add(&conn, &embedder, "stets-subject", "stet", "stet's fact");

    let err = store::append::append(
        &conn,
        &Key::new("stets-subject").unwrap(),
        "a line from a sibling",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect_err("a sibling is refused");
    assert!(format!("{err}").contains("may not write"), "{err}");
    assert_eq!(body_of(&conn, "stets-subject"), "stet's fact");
}

#[test]
fn a_link_in_the_appended_line_becomes_an_edge() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "subject", "cline", "the fact");
    add(&conn, &embedder, "neighbour", "cline", "another subject");

    store::append::append(
        &conn,
        &Key::new("subject").unwrap(),
        "see [[neighbour]] for the rest",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");

    let edges: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_link WHERE to_key = 'neighbour' AND to_type = 'memory'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        edges, 1,
        "the new line's token is a live edge, not just text"
    );
}

#[test]
fn a_protected_row_keeps_its_lease_gate() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into("pinned").unwrap(),
        title: "pinned".into(),
        body: "the first fact".into(),
        asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
        tags: vec![store::PROTECTED.to_string()],
        ..Default::default()
    };
    common::add_now(&conn, &embedder, &mem).expect("add");

    let err = store::append::append(
        &conn,
        &Key::new("pinned").unwrap(),
        "sneaked line",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect_err("a protected row needs a lease");
    assert!(format!("{err}").contains("PROTECTED"), "{err}");
    assert_eq!(body_of(&conn, "pinned"), "the first fact");

    store::claim::acquire(&conn, "pinned", &Pen::new("cline").unwrap(), Some(60))
        .expect("take the lease");
    let out = store::append::append(
        &conn,
        &Key::new("pinned").unwrap(),
        "a leased line",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("under a live lease it writes");
    assert!(out.appended);
}

#[test]
fn three_terse_appends_may_not_build_the_body_upsert_refuses() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "runs", "cline", "the subject");

    store::append::append(
        &conn,
        &Key::new("runs").unwrap(),
        "2026-11-09T02:17Z probe ran, 3 rows",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("first");
    store::append::append(
        &conn,
        &Key::new("runs").unwrap(),
        "2026-11-09T05:17Z probe ran, 3 rows",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("second");

    let err = store::append::append(
        &conn,
        &Key::new("runs").unwrap(),
        "2026-11-09T11:17Z probe ran, 3 rows",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect_err("the RESULT is a run record, whatever the line was");
    assert!(
        format!("{err}").to_lowercase().contains("run record"),
        "{err}"
    );

    let forced = store::append::append(
        &conn,
        &Key::new("runs").unwrap(),
        "2026-11-09T11:17Z probe ran, 3 rows",
        Some(&Pen::new("cline").unwrap()),
        true,
    )
    .expect("force writes it");
    assert!(forced.appended);
}

#[test]
fn case_is_part_of_the_fact() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        "routes",
        "cline",
        "the write door is documented here",
    );

    store::append::append(
        &conn,
        &Key::new("routes").unwrap(),
        "POST /memory is the write door",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("first");
    let second = store::append::append(
        &conn,
        &Key::new("routes").unwrap(),
        "post /memory is the write door",
        Some(&Pen::new("cline").unwrap()),
        false,
    )
    .expect("append");
    assert!(second.appended, "a case-distinct line is a different line");
    assert!(body_of(&conn, "routes").contains("post /memory is the write door"));
}
