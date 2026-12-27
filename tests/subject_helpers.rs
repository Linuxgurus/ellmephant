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
fn create_without_subject_key_leaves_null_and_explicit_attaches_or_mints() {
    let (_d, conn) = store();
    add(&conn, "unattached", "Unattached", "facts", None);
    assert_eq!(subject_of(&conn, "unattached"), None);
    assert_eq!(subject_count(&conn), 0);

    add(
        &conn,
        "jane-face",
        "Jane face",
        "face facts",
        Some("jane-doe"),
    );
    let sid_a = subject_of(&conn, "jane-face").expect("explicit subject");
    assert_eq!(subject_key_of_id(&conn, sid_a), "jane-doe");
    assert_eq!(subject_count(&conn), 1);

    add(
        &conn,
        "jane-health",
        "Jane health",
        "health facts",
        Some("jane-doe"),
    );
    assert_eq!(subject_of(&conn, "jane-health"), Some(sid_a));
    assert_eq!(subject_count(&conn), 1);
    assert_ne!(subject_key_of_id(&conn, sid_a), "jane-health");

    add(&conn, "other-row", "Other", "body", Some("custom-subject"));
    let sid_custom = subject_of(&conn, "other-row").expect("subject");
    assert_eq!(subject_key_of_id(&conn, sid_custom), "custom-subject");
    assert_eq!(subject_count(&conn), 2);
}

#[test]
fn metadata_only_rewrite_keeps_legacy_null_and_explicit_key_attaches_or_rejects() {
    let (_d, conn) = store();
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-row', 'Legacy', 'old body')",
        [],
    )
    .unwrap();
    assert_eq!(subject_of(&conn, "legacy-row"), None);
    let body_before: String = conn
        .query_row(
            "SELECT body FROM memory WHERE key = 'legacy-row'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    store::merge(
        &conn,
        &Patch {
            key: Some(key("legacy-row")),
            tags: Some(vec!["tag".into()]),
            ..Default::default()
        },
    )
    .expect("tag-only rewrite");
    assert_eq!(subject_of(&conn, "legacy-row"), None);
    assert_eq!(subject_count(&conn), 0);
    let body_after: String = conn
        .query_row(
            "SELECT body FROM memory WHERE key = 'legacy-row'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(body_after, body_before);

    add(&conn, "fresh-row", "Fresh", "new body", Some("legacy-row"));
    let sid = subject_of(&conn, "legacy-row").expect("backfilled");
    assert_eq!(subject_key_of_id(&conn, sid), "legacy-row");
    assert_eq!(subject_of(&conn, "fresh-row"), Some(sid));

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
    assert_eq!(subject_of(&conn, "legacy-two"), None);
    let versions: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_version WHERE type = 'memory' AND key = 'legacy-two'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(versions, 0);
    assert_eq!(subject_count(&conn), 1);

    let err = store::merge(
        &conn,
        &Patch {
            key: Some(key("legacy-two")),
            subject_key: Some("Bad Key / nope".into()),
            ..Default::default()
        },
    )
    .expect_err("invalid explicit subject_key rejected");
    assert!(format!("{err}").contains("subject_key"), "{err}");
    assert_eq!(subject_of(&conn, "legacy-two"), None);

    store::merge(
        &conn,
        &Patch {
            key: Some(key("legacy-two")),
            subject_key: Some("jane-doe".into()),
            ..Default::default()
        },
    )
    .expect("explicit key attaches");
    let attached = subject_of(&conn, "legacy-two").expect("attached");
    assert_eq!(subject_key_of_id(&conn, attached), "jane-doe");

    store::merge(
        &conn,
        &Patch {
            key: Some(key("legacy-two")),
            tags: Some(vec!["kept".into()]),
            ..Default::default()
        },
    )
    .expect("rewrite existing subject");
    assert_eq!(subject_of(&conn, "legacy-two"), Some(attached));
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
fn minted_key_collision_attaches_only_when_explicit_and_memory_key_equals_subject_key_targets_row()
{
    let (_d, conn) = store();
    conn.execute("INSERT INTO subject (key) VALUES ('taken')", [])
        .unwrap();
    let existing_sid: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'taken'", [], |r| {
            r.get(0)
        })
        .unwrap();
    add(&conn, "taken", "Taken", "body", None);
    assert_eq!(subject_of(&conn, "taken"), None);
    assert_eq!(subject_count(&conn), 1);
    add(
        &conn,
        "taken-explicit",
        "Taken explicit",
        "body",
        Some("taken"),
    );
    assert_eq!(subject_of(&conn, "taken-explicit"), Some(existing_sid));
    assert_eq!(subject_count(&conn), 1);

    add(&conn, "same-key", "Same", "one", Some("same-key"));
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
    add(
        &conn,
        "parent",
        "Parent",
        "fact one\nfact two",
        Some("parent-subject"),
    );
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

    add(
        &conn,
        "rebal-from",
        "From",
        "keep\nmove me",
        Some("from-subject"),
    );
    add(&conn, "rebal-to", "To", "target", Some("to-subject"));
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
    add(&conn, "survivor", "Survivor", "base line", Some("survivor"));
    add(
        &conn,
        "absorbed",
        "Absorbed",
        "extra line",
        Some("absorbed"),
    );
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

#[test]
fn subject_search_lists_memory_counts_and_filters_by_query_and_prefix() {
    let (_d, conn) = store();
    add(&conn, "james-row-1", "James one", "fact", Some("james"));
    add(&conn, "james-row-2", "James two", "fact", Some("james"));
    add(
        &conn,
        "james-blackwell-row",
        "JB",
        "fact",
        Some("james-blackwell"),
    );
    add(&conn, "stet-row", "Stet", "fact", Some("stet-health"));
    add(&conn, "unattached", "None", "fact", None);

    let all = store::subject::search(&conn, None, None, 50).unwrap();
    assert_eq!(
        all.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        vec!["james", "james-blackwell", "stet-health"]
    );
    assert_eq!(all[0].memory_count, 2);
    assert_eq!(all[1].memory_count, 1);
    assert!(all[0].id > 0);

    let query = store::subject::search(&conn, Some("JAMES"), None, 50).unwrap();
    assert_eq!(
        query.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        vec!["james", "james-blackwell"]
    );
    let prefix = store::subject::search(&conn, None, Some("james-"), 50).unwrap();
    assert_eq!(
        prefix.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        vec!["james-blackwell"]
    );
    let limited = store::subject::search(&conn, Some("james"), None, 1).unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].key, "james");
    assert!(
        store::subject::search(&conn, Some("nobody"), None, 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn upsert_reply_reports_subject_created_only_when_a_new_subject_is_minted() {
    let (_d, conn) = store();
    let created = store::merge(
        &conn,
        &Patch {
            key: Some(key("row-a")),
            title: Some("A".into()),
            body: Some("body".into()),
            subject_key: Some("jane-doe".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(created.subject_key.as_deref(), Some("jane-doe"));
    assert!(created.subject_id.is_some());
    assert!(created.subject_created);
    let again = store::merge(
        &conn,
        &Patch {
            key: Some(key("row-b")),
            title: Some("B".into()),
            body: Some("body".into()),
            subject_key: Some("jane-doe".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(again.subject_id, created.subject_id);
    assert!(!again.subject_created);
    let plain = store::merge(
        &conn,
        &Patch {
            key: Some(key("row-c")),
            title: Some("C".into()),
            body: Some("body".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(plain.subject_id, None);
    assert_eq!(plain.subject_key, None);
    assert!(!plain.subject_created);
}
