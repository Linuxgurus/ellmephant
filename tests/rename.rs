//! #256 — `memory_rename`: one transaction, same authority as delete, links/preload/triage follow.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Pen;
use ellmephant::store::audience::Reader;
use ellmephant::store::{self, Memory, links, project, triage};
use rusqlite::Connection;

const DIM: usize = 64;

fn open() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn add(conn: &Connection, key: &str, body: &str, owner: Option<&str>) {
    let mem = Memory {
        key: key.to_string(),
        title: key.to_string(),
        body: body.to_string(),
        asserted_by: owner.map(str::to_string),
        owner: owner.map(str::to_string),
        ..Default::default()
    };
    let embedder = HashEmbedder::new(DIM);
    common::add_now(conn, &embedder, &mem).expect("add");
}

fn project_fixture(key: &str) -> project::Project {
    project::Project {
        key: key.to_string(),
        title: key.to_string(),
        ..Default::default()
    }
}

#[test]
fn rename_is_one_transaction_and_links_preloads_and_triage_follow_it() {
    let (_dir, conn) = open();
    add(&conn, "old", "the old body", Some("tester"));
    add(&conn, "ref", "see [[old]] and `[[old]]`", Some("tester"));
    add(&conn, "other", "unrelated", Some("tester"));
    project::upsert(
        &conn,
        &project_fixture("p"),
        Some(&["old".to_string(), "other".to_string()]),
    )
    .expect("project");
    triage::record(
        &conn,
        &Reader::everything(),
        &Pen::new("tester").unwrap(),
        &["old".to_string(), "other".to_string()],
        "leave",
        Some("keep both"),
    )
    .expect("triage");

    let before_versions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_version WHERE type = 'memory' AND key = 'old'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let out =
        links::rename_by(&conn, &Pen::new("tester").unwrap(), "old", "renamed").expect("rename");
    assert_eq!(out.key, "renamed");
    assert_eq!(
        out.bodies, 1,
        "the referrer's prose token moved; the code span did not"
    );
    assert_eq!(out.edges, 1, "the link edge repointed");
    assert_eq!(out.preloads, 1, "the project preload followed");
    assert_eq!(out.triage_pairs, 1, "the triage pair address followed");
    assert_eq!(out.versions_retained, before_versions);

    assert!(store::get(&conn, "old").unwrap().is_none());
    assert_eq!(
        store::get(&conn, "renamed").unwrap().unwrap().body,
        "the old body",
        "the renamed row's own body is unchanged"
    );
    assert_eq!(
        store::get(&conn, "ref").unwrap().unwrap().body,
        "see [[renamed]] and `[[old]]`",
        "only prose links are rewritten"
    );

    let preload: String = conn
        .query_row("SELECT mem_preload FROM project WHERE key = 'p'", [], |r| {
            r.get(0)
        })
        .expect("preload");
    assert!(preload.contains("renamed"), "preload: {preload}");
    assert!(!preload.contains("old"), "preload: {preload}");

    let verdicts = triage::list(&conn, &Reader::everything(), None, 50).unwrap();
    assert_eq!(verdicts.total, 1);
    assert_eq!(verdicts.rows[0].keys, ["other", "renamed"]);
    assert_eq!(
        verdicts.rows[0].verdict, "leave",
        "the verdict survives the rename by hash"
    );
    assert!(!verdicts.rows[0].stale, "the texts did not change");
}

#[test]
fn rename_refuses_an_existing_target_and_keeps_the_source() {
    let (_dir, conn) = open();
    add(&conn, "one", "first", Some("tester"));
    add(&conn, "two", "second", Some("tester"));
    let err = links::rename_by(&conn, &Pen::new("tester").unwrap(), "one", "two").unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(store::get(&conn, "one").unwrap().is_some());
    assert!(store::get(&conn, "two").unwrap().is_some());
}

#[test]
fn rename_requires_the_same_authority_as_delete() {
    let (_dir, conn) = open();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('other', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('tester', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    add(&conn, "theirs", "owned by another pen", Some("other"));
    let err = links::rename_by(&conn, &Pen::new("tester").unwrap(), "theirs", "mine").unwrap_err();
    assert!(err.to_string().contains("may not write"), "{err}");
    assert!(err.to_string().contains("other"), "names the owner: {err}");
    assert!(store::get(&conn, "theirs").unwrap().is_some());
    assert!(store::get(&conn, "mine").unwrap().is_none());

    add(&conn, "locked", "protected body", Some("tester"));
    conn.execute(
        "UPDATE memory SET tags = 'protected' WHERE key = 'locked'",
        [],
    )
    .unwrap();
    let err = links::rename_by(&conn, &Pen::new("tester").unwrap(), "locked", "free").unwrap_err();
    assert!(err.to_string().contains("PROTECTED"), "{err}");
    assert!(store::get(&conn, "locked").unwrap().is_some());
}

#[test]
fn renaming_to_the_same_key_is_a_noop() {
    let (_dir, conn) = open();
    add(&conn, "same", "body", Some("tester"));
    let out = links::rename_by(&conn, &Pen::new("tester").unwrap(), "same", "same").unwrap();
    assert_eq!((out.bodies, out.edges, out.preloads), (0, 0, 0));
    assert!(store::get(&conn, "same").unwrap().is_some());
}
