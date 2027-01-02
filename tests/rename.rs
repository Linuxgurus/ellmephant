//! #256 — `memory_rename`: one transaction, same authority as delete, links/preload follow.
use ellmephant::names::Key;

use crate::common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Pen;
use ellmephant::store::{self, Memory, links};
use rusqlite::Connection;

const DIM: usize = 64;

fn open() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn add(conn: &Connection, key: &str, body: &str, owner: Option<&str>) {
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        asserted_by: owner.map(|v| TryInto::<ellmephant::names::Pen>::try_into(v).unwrap()),
        ..Default::default()
    };
    let embedder = HashEmbedder::new(DIM);
    common::add_now(conn, &embedder, &mem).expect("add");
}

#[test]
fn rename_is_one_transaction_and_links_follow_it() {
    let (_dir, conn) = open();
    add(&conn, "old", "the old body", Some("tester"));
    add(&conn, "ref", "see [[old]] and `[[old]]`", Some("tester"));
    add(&conn, "other", "unrelated", Some("tester"));
    links::relate(
        &conn,
        &Key::new("old").unwrap(),
        &Key::new("other").unwrap(),
        "extends",
        &Pen::new("tester").unwrap(),
    )
    .unwrap();
    let before_versions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_version WHERE type = 'memory' AND key = 'old'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let out = links::rename_by(
        &conn,
        &Pen::new("tester").unwrap(),
        &Key::new("old").unwrap(),
        &Key::new("renamed").unwrap(),
    )
    .expect("rename");
    assert_eq!(out.key, "renamed");
    assert_eq!(out.bodies, 0, "rename rewrites no body");
    assert_eq!(out.edges, 0, "edges are by id and need no rewrite");
    assert_eq!(out.versions_retained, before_versions);

    assert!(store::get(&conn, "old").unwrap().is_none());
    assert_eq!(
        store::get(&conn, "renamed").unwrap().unwrap().body,
        "the old body",
        "the renamed row's own body is unchanged"
    );
    assert_eq!(
        store::get(&conn, "ref").unwrap().unwrap().body,
        "see old and `[[old]]`",
        "rename never rewrites prose; the token was stripped when the row was written"
    );
    let from_new = links::links_of(&conn, "renamed").unwrap();
    assert_eq!(from_new.len(), 1);
    assert_eq!(from_new[0].key, "other");
}

#[test]
fn rename_refuses_an_existing_target_and_keeps_the_source() {
    let (_dir, conn) = open();
    add(&conn, "one", "first", Some("tester"));
    add(&conn, "two", "second", Some("tester"));
    let err = links::rename_by(
        &conn,
        &Pen::new("tester").unwrap(),
        &Key::new("one").unwrap(),
        &Key::new("two").unwrap(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(store::get(&conn, "one").unwrap().is_some());
    assert!(store::get(&conn, "two").unwrap().is_some());
}

#[test]
fn rename_requires_a_live_lease_for_a_protected_row() {
    let (_dir, conn) = open();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('tester', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    add(&conn, "locked", "protected body", Some("tester"));
    conn.execute(
        "UPDATE memory SET tags = 'protected' WHERE key = 'locked'",
        [],
    )
    .unwrap();
    let err = links::rename_by(
        &conn,
        &Pen::new("tester").unwrap(),
        &Key::new("locked").unwrap(),
        &Key::new("free").unwrap(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("PROTECTED"), "{err}");
    assert!(store::get(&conn, "locked").unwrap().is_some());
}

#[test]
fn renaming_to_the_same_key_is_a_noop() {
    let (_dir, conn) = open();
    add(&conn, "same", "body", Some("tester"));
    let out = links::rename_by(
        &conn,
        &Pen::new("tester").unwrap(),
        &Key::new("same").unwrap(),
        &Key::new("same").unwrap(),
    )
    .unwrap();
    assert_eq!((out.bodies, out.edges), (0, 0));
    assert!(store::get(&conn, "same").unwrap().is_some());
}
