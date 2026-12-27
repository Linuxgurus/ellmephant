//! #491 — subject store helpers: mint, attach, backfill-on-touch, collision, split/merge/rename.

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::names::Key;
use ellmephant::store::consolidator::{SplitPart, rebalance, split};
use ellmephant::store::{self, Memory, Patch, links};
use rusqlite::Connection;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    (dir, conn)
}

fn key(s: &str) -> Key {
    Key::new(s).expect("key")
}

fn add(conn: &Connection, k: &str, title: &str, body: &str, subject_key: Option<&str>) -> i64 {
    let (id, _) = store::add(
        conn,
        &Memory {
            key: key(k),
            title: title.to_string(),
            body: body.to_string(),
            subject_key: subject_key.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("add memory");
    id
}

fn subject_of(conn: &Connection, k: &str) -> Option<i64> {
    conn.query_row("SELECT subject_id FROM memory WHERE key = ?1", [k], |r| {
        r.get(0)
    })
    .expect("subject_id")
}

fn subject_key_of_id(conn: &Connection, id: i64) -> String {
    conn.query_row("SELECT key FROM subject WHERE id = ?1", [id], |r| r.get(0))
        .expect("subject key")
}

fn subject_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .expect("count subjects")
}

#[test]
fn mint_on_create_and_explicit_attach_to_existing_or_new_subject() {
    let (_d, conn) = store();
    let a = add(&conn, "jane-face", "Jane face", "face facts", None);
    let sid_a = subject_of(&conn, "jane-face").expect("minted subject");
    assert_eq!(subject_key_of_id(&conn, sid_a), "jane-face");
    assert_eq!(subject_count(&conn), 1);
    let _ = a;

    // Second row, own key, explicitly attaches to the existing subject.
    add(
        &conn,
        "jane-health",
        "Jane health",
        "health facts",
        Some("jane-face"),
    );
    assert_eq!(subject_of(&conn, "jane-health"), Some(sid_a));
    assert_eq!(subject_count(&conn), 1);
    assert_ne!(
        subject_key_of_id(&conn, sid_a),
        "jane-health",
        "subject key stays the first/keyed anchor"
    );

    // Explicit subject_key with no matching subject/memory mints that key.
    add(&conn, "other-row", "Other", "body", Some("custom-subject"));
    let sid_custom = subject_of(&conn, "other-row").expect("subject");
    assert_eq!(subject_key_of_id(&conn, sid_custom), "custom-subject");
    assert_eq!(subject_count(&conn), 2);
}

#[test]
fn legacy_candidate_backfill_on_touch_is_metadata_only_and_new_row_attaches() {
    let (_d, conn) = store();
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-row', 'Legacy', 'old body')",
        [],
    )
    .unwrap();
    assert_eq!(subject_of(&conn, "legacy-row"), None);
    let (body_before, updated_before): (String, String) = conn
        .query_row(
            "SELECT body, updated FROM memory WHERE key = 'legacy-row'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    add(&conn, "fresh-row", "Fresh", "new body", Some("legacy-row"));
    let sid = subject_of(&conn, "legacy-row").expect("backfilled");
    assert_eq!(subject_key_of_id(&conn, sid), "legacy-row");
    assert_eq!(
        subject_of(&conn, "fresh-row"),
        Some(sid),
        "new row attaches"
    );
    let (body_after, updated_after): (String, String) = conn
        .query_row(
            "SELECT body, updated FROM memory WHERE key = 'legacy-row'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(body_after, body_before, "metadata backfill touches no body");
    assert_eq!(
        updated_after, updated_before,
        "metadata backfill touches no updated"
    );

    // Rewrite of a legacy row with identical content backfills metadata with no version bump.
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-two', 'Same', 'same body')",
        [],
    )
    .unwrap();
    store::merge(
        &conn,
        &Patch {
            key: Some(key("legacy-two")),
            title: Some("Same".into()),
            body: Some("same body".into()),
            ..Default::default()
        },
    )
    .expect("rewrite legacy two");
    let sid_two = subject_of(&conn, "legacy-two").expect("backfilled on rewrite");
    assert_eq!(subject_key_of_id(&conn, sid_two), "legacy-two");
    let versions: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_version WHERE type = 'memory' AND key = 'legacy-two'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(versions, 0, "metadata backfill creates no version");
    assert_eq!(subject_count(&conn), 2);
}

#[test]
fn new_subject_key_from_memory_upsert_enforces_slug_rule_but_existing_raw_is_accepted() {
    let (_d, conn) = store();
    for bad in ["Jane Doe / health", "jane_doe", &"x".repeat(101)] {
        let err = store::add(
            &conn,
            &Memory {
                key: key("row-bad"),
                title: "Bad subject".into(),
                body: "body".into(),
                subject_key: Some(bad.to_string()),
                ..Default::default()
            },
        )
        .expect_err("invalid new subject key must refuse");
        assert!(
            format!("{err}").contains("subject_key")
                || format!("{err}").contains("short slug like jane-doe"),
            "{err}"
        );
    }
    assert_eq!(subject_count(&conn), 0, "no subject minted on refusal");

    // An existing raw legacy memory key is accepted/backfilled without slug validation.
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('Legacy / Key', 'Legacy', 'b')",
        [],
    )
    .unwrap();
    add(&conn, "new-row", "New", "b", Some("Legacy / Key"));
    let sid = subject_of(&conn, "Legacy / Key").expect("backfilled raw legacy key");
    assert_eq!(subject_key_of_id(&conn, sid), "Legacy / Key");
    assert_eq!(subject_of(&conn, "new-row"), Some(sid));
}

#[test]
fn minted_key_collision_attaches_and_memory_key_equals_subject_key_targets_row() {
    let (_d, conn) = store();
    conn.execute("INSERT INTO subject (key) VALUES ('taken')", [])
        .unwrap();
    let existing_sid: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'taken'", [], |r| {
            r.get(0)
        })
        .unwrap();
    add(&conn, "taken", "Taken", "body", None);
    assert_eq!(subject_of(&conn, "taken"), Some(existing_sid));
    assert_eq!(
        subject_count(&conn),
        1,
        "collision attaches, does not fail UNIQUE"
    );

    // memory.key == subject_key: the existing row is the target (update, not duplicate).
    add(&conn, "same-key", "Same", "one", None);
    let sid = subject_of(&conn, "same-key").unwrap();
    store::merge(
        &conn,
        &Patch {
            key: Some(key("same-key")),
            body: Some("two".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory WHERE key = 'same-key'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(subject_of(&conn, "same-key"), Some(sid));
    assert_eq!(subject_count(&conn), 2);
}

#[test]
fn split_inherits_parent_subject_and_rebalance_keeps_each_rows_subject() {
    let (_d, conn) = store();
    add(&conn, "parent", "Parent", "fact one\nfact two", None);
    let parent_sid = subject_of(&conn, "parent").expect("subject");
    let outcome = split(
        &conn,
        &key("parent"),
        vec![
            SplitPart {
                key: key("part-a"),
                title: "Part A".into(),
                body: "fact one".into(),
                tags: None,
            },
            SplitPart {
                key: key("part-b"),
                title: "Part B".into(),
                body: "fact two".into(),
                tags: None,
            },
        ],
        None,
    )
    .expect("split");
    assert_eq!(outcome.hub, key("parent"));
    assert_eq!(subject_of(&conn, "parent"), Some(parent_sid));
    assert_eq!(subject_of(&conn, "part-a"), Some(parent_sid));
    assert_eq!(subject_of(&conn, "part-b"), Some(parent_sid));

    // Rebalance between two rows with different subjects leaves each subject alone.
    add(&conn, "rebal-from", "From", "keep\nmove me", None);
    add(&conn, "rebal-to", "To", "target", None);
    let from_sid = subject_of(&conn, "rebal-from").unwrap();
    let to_sid = subject_of(&conn, "rebal-to").unwrap();
    assert_ne!(from_sid, to_sid);
    rebalance(&conn, &key("rebal-from"), &key("rebal-to"), "move me", None).expect("rebalance");
    assert_eq!(subject_of(&conn, "rebal-from"), Some(from_sid));
    assert_eq!(subject_of(&conn, "rebal-to"), Some(to_sid));
}

#[test]
fn merge_keeps_survivor_subject_and_rename_keeps_subject_immutable() {
    let (_d, conn) = store();
    add(&conn, "survivor", "Survivor", "base line", None);
    add(&conn, "absorbed", "Absorbed", "extra line", None);
    let survivor_sid = subject_of(&conn, "survivor").unwrap();
    let absorbed_sid = subject_of(&conn, "absorbed").unwrap();
    assert_ne!(survivor_sid, absorbed_sid);
    links::merge_into(&conn, &key("absorbed"), &key("survivor"), None).expect("merge");
    assert_eq!(subject_of(&conn, "survivor"), Some(survivor_sid));
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM memory WHERE key = 'absorbed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );

    // Rename changes memory.key only; subject_id and subject.key are immutable.
    let before = conn
        .query_row(
            "SELECT key FROM subject WHERE id = ?1",
            [survivor_sid],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    store::rename::rename(&conn, &key("survivor"), &key("renamed-row")).expect("rename");
    assert_eq!(subject_of(&conn, "renamed-row"), Some(survivor_sid));
    let after = conn
        .query_row(
            "SELECT key FROM subject WHERE id = ?1",
            [survivor_sid],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    assert_eq!(
        before, after,
        "subject key is immutable across memory rename"
    );
    assert_eq!(after, "survivor");
}
