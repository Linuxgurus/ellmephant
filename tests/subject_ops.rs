use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::mcp;
use ellmephant::names::{Key, Pen};
use ellmephant::store::subject::admin::{self, merge, split};
use ellmephant::store::{self, Memory};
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

fn pen() -> Pen {
    Pen::new("cline").expect("pen")
}

fn add(conn: &Connection, k: &str, subject: Option<&str>) {
    store::add(
        conn,
        &Memory {
            key: key(k),
            title: k.to_string(),
            body: format!("facts for {k}"),
            subject_key: subject.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("add memory");
}

fn subject_id(conn: &Connection, subject_key: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM subject WHERE key = ?1",
        [subject_key],
        |r| r.get(0),
    )
    .ok()
}

fn subject_of(conn: &Connection, memory_key: &str) -> Option<i64> {
    conn.query_row(
        "SELECT subject_id FROM memory WHERE key = ?1",
        [memory_key],
        |r| r.get(0),
    )
    .expect("subject_id")
}

fn subject_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .expect("count")
}

#[test]
fn merge_absorbs_many_subjects_into_existing_and_new_targets() {
    let (_d, conn) = store();
    add(&conn, "one-a", Some("a"));
    add(&conn, "one-b", Some("b"));
    add(&conn, "two-b", Some("b"));
    let keeper = subject_id(&conn, "a").expect("source subject a");
    let out = merge(&conn, &["a".into(), "b".into()], "general", Some(&pen())).expect("merge");
    assert_eq!(out.into, "general");
    assert!(out.subject_created);
    assert_eq!(out.subjects_removed, 2);
    assert_eq!(out.memories_moved, 3);
    let target = subject_id(&conn, "general").expect("target");
    assert_eq!(out.subject_id, target);
    assert_ne!(target, keeper);
    assert_eq!(subject_count(&conn), 1);
    for k in ["one-a", "one-b", "two-b"] {
        assert_eq!(subject_of(&conn, k), Some(target));
    }
    let n: i64 = conn
        .query_row("SELECT n FROM subject WHERE id = ?1", [target], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 3);
    let record: (String, String, String) = conn
        .query_row(
            "SELECT source, subject, detail FROM record WHERE id = ?1",
            [out.record_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(record.0, "consolidator");
    assert_eq!(record.1, "subject_merge");
    assert!(record.2.contains("subject_merge"));
    assert!(!record.2.contains("one-a"));
}

#[test]
fn merge_moves_pending_short_term_items_and_refuses_bad_sources() {
    let (_d, conn) = store();
    add(&conn, "a-row", Some("short-a"));
    add(&conn, "b-row", Some("target"));
    let old = subject_id(&conn, "short-a").expect("short-a");
    store::short_term::learn(
        &conn,
        "short-a",
        &["pending fact".into()],
        &[],
        &[],
        &pen(),
        None,
    )
    .expect("learn");
    let before: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term WHERE subject_id = ?1",
            [old],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(before, 1);
    let out = merge(&conn, &["short-a".into()], "target", Some(&pen())).expect("merge");
    assert_eq!(out.short_term_moved, 1);
    let target = subject_id(&conn, "target").unwrap();
    let after: (i64, String) = conn
        .query_row(
            "SELECT count(*), min(subject_key) FROM short_term WHERE subject_id = ?1",
            [target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, (1, "target".to_string()));
    assert_eq!(subject_count(&conn), 1);
    assert!(merge(&conn, &["target".into()], "target", Some(&pen())).is_err());
    assert!(merge(&conn, &["missing".into()], "target", Some(&pen())).is_err());
    assert!(merge(&conn, &[], "target", Some(&pen())).is_err());
}

#[test]
fn merge_new_key_may_not_collide_with_a_memory_key() {
    let (_d, conn) = store();
    add(&conn, "a-row", Some("a"));
    add(&conn, "existing-memory", Some("b"));
    let err = merge(
        &conn,
        &["a".into(), "b".into()],
        "existing-memory",
        Some(&pen()),
    )
    .expect_err("memory key collision refused");
    assert!(format!("{err}").contains("memory key"), "{err}");
    assert_eq!(subject_count(&conn), 2);
}

#[test]
fn split_moves_named_memories_into_a_new_subject_and_refreshes_both() {
    let (_d, conn) = store();
    add(&conn, "m1", Some("broad"));
    add(&conn, "m2", Some("broad"));
    add(&conn, "m3", Some("broad"));
    let source = subject_id(&conn, "broad").unwrap();
    let out = split(&conn, "broad", "specific", &[key("m3")], Some(&pen())).expect("split");
    assert_eq!(out.from, "broad");
    assert_eq!(out.new_key, "specific");
    assert_eq!(out.memories_moved, 1);
    assert_eq!(out.memories_remaining, 2);
    let target = subject_id(&conn, "specific").unwrap();
    assert_eq!(out.subject_id, target);
    assert_eq!(subject_of(&conn, "m1"), Some(source));
    assert_eq!(subject_of(&conn, "m2"), Some(source));
    assert_eq!(subject_of(&conn, "m3"), Some(target));
    let n_source: i64 = conn
        .query_row("SELECT n FROM subject WHERE id = ?1", [source], |r| {
            r.get(0)
        })
        .unwrap();
    let n_target: i64 = conn
        .query_row("SELECT n FROM subject WHERE id = ?1", [target], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!((n_source, n_target), (2, 1));
    let detail: String = conn
        .query_row(
            "SELECT detail FROM record WHERE id = ?1",
            [out.record_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(detail.contains("subject_split"));
    assert!(!detail.contains("m3"));
}

#[test]
fn split_refuses_existing_target_foreign_memory_all_memories_and_duplicates() {
    let (_d, conn) = store();
    add(&conn, "m1", Some("broad"));
    add(&conn, "m2", Some("broad"));
    add(&conn, "other", Some("other"));
    add(&conn, "existing-memory", None);

    let err = split(&conn, "broad", "specific", &[key("m1")], Some(&pen())).expect("split");
    assert_eq!(err.memories_remaining, 1);
    assert!(split(&conn, "broad", "specific", &[key("m2")], Some(&pen())).is_err());

    add(&conn, "m3", Some("broad2"));
    add(&conn, "m4", Some("broad2"));
    assert!(
        split(
            &conn,
            "broad2",
            "existing-memory",
            &[key("m3")],
            Some(&pen())
        )
        .is_err()
    );
    assert!(split(&conn, "broad2", "fresh", &[key("other")], Some(&pen())).is_err());
    assert!(split(&conn, "broad2", "fresh", &[key("missing")], Some(&pen())).is_err());
    assert!(
        split(
            &conn,
            "broad2",
            "fresh",
            &[key("m3"), key("m4")],
            Some(&pen())
        )
        .is_err()
    );
    assert!(
        split(
            &conn,
            "broad2",
            "fresh",
            &[key("m3"), key("m3")],
            Some(&pen())
        )
        .is_err()
    );
    assert!(split(&conn, "broad2", "fresh", &[], Some(&pen())).is_err());
    assert_eq!(subject_of(&conn, "m3"), subject_id(&conn, "broad2"));
}

#[test]
fn subject_admin_tools_are_second_level_hygiene_and_in_memory_admin_set() {
    for name in ["subject_merge", "subject_split"] {
        let spec = mcp::spec(name).expect("catalog row");
        assert_eq!(spec.group, "hygiene");
        assert!(!spec.core);
        assert!(
            mcp::set_tools("memory_admin")
                .expect("memory_admin set")
                .contains(&name)
        );
    }
}

#[test]
fn subject_admin_params_accept_single_or_many_lists() {
    let p: mcp::SubjectMergeParams =
        serde_json::from_value(serde_json::json!({"from": "a", "into": "general"})).unwrap();
    assert_eq!(p.from.into_vec(), vec!["a"]);
    let p: mcp::SubjectMergeParams =
        serde_json::from_value(serde_json::json!({"from": ["a", "b"], "into": "general"})).unwrap();
    assert_eq!(p.from.into_vec(), vec!["a", "b"]);
    let p: mcp::SubjectSplitParams =
        serde_json::from_value(serde_json::json!({"key": "a", "new_key": "b", "keys": "m1"}))
            .unwrap();
    assert_eq!(p.keys.into_vec(), vec!["m1"]);
    let p: mcp::SubjectSplitParams = serde_json::from_value(
        serde_json::json!({"key": "a", "new_key": "b", "keys": ["m1", "m2"]}),
    )
    .unwrap();
    assert_eq!(p.keys.into_vec(), vec!["m1", "m2"]);
}

#[test]
fn admin_outcomes_serialize() {
    let out = admin::MergeOutcome {
        into: "a".into(),
        from: vec!["b".into()],
        subject_id: 1,
        subject_created: false,
        memories_moved: 1,
        short_term_moved: 0,
        subjects_removed: 1,
        record_id: 3,
    };
    assert!(
        serde_json::to_string(&out)
            .unwrap()
            .contains("\"into\":\"a\"")
    );
}
