//! #523 — one-off migration from prose `[[key]]` tokens to judged undirected edges.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::db::migrate;
use ellmephant::embed::projection;
use ellmephant::store::links;
use rusqlite::{Connection, params};

fn downgrade_to_84(conn: &Connection) {
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_link_b;
         DROP TABLE memory_link;
         CREATE TABLE memory_link (
           from_id INTEGER NOT NULL REFERENCES memory(id) ON DELETE CASCADE,
           to_key  TEXT    NOT NULL,
           rel     TEXT    NOT NULL DEFAULT 'see',
           to_type TEXT    NOT NULL DEFAULT 'memory',
           PRIMARY KEY (from_id, to_key, rel)
         ) WITHOUT ROWID;
         CREATE INDEX idx_link_to ON memory_link(to_key);
         DELETE FROM meta WHERE k = 'migration.0085.links';
         DELETE FROM encode_queue;
         DELETE FROM memory_version;
         DELETE FROM history_fts;",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 84).unwrap();
}

fn add_raw(conn: &Connection, key: &str, title: &str, body: &str) -> i64 {
    conn.execute(
        "INSERT INTO memory (key, title, body, tags) VALUES (?1, ?2, ?3, '')",
        params![key, title, body],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn old_edge(conn: &Connection, from: i64, to: &str) {
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, rel, to_type)
         VALUES (?1, ?2, 'see', 'memory')",
        params![from, to],
    )
    .unwrap();
}

#[test]
fn migration_preflights_converts_strips_snapshots_and_enqueues_exact_changed_rows() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    downgrade_to_84(&conn);
    let changed_id = add_raw(
        &conn,
        "changed",
        "Changed title",
        "see [[target]] and `[[target]]` plus [[ghost]]",
    );
    let target_id = add_raw(&conn, "target", "Target title", "points back [[changed]]");
    add_raw(&conn, "code-only", "Code only", "write `[[target]]` only");
    add_raw(&conn, "plain", "Plain", "no links here");
    old_edge(&conn, changed_id, "target");
    old_edge(&conn, changed_id, "ghost");
    old_edge(&conn, target_id, "changed");
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0085");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());

    // Schema: directed projection gone, new shape present.
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('memory_link') ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        columns,
        vec!["a_id", "b_id", "why", "asserted_by", "asserted_at"]
    );
    let old_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='memory_link_old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old_exists, 0, "old table dropped");
    let index_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='index' AND name='idx_link_b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index_exists, 1);

    // Reciprocal pair collapses into one legacy undirected edge; dangling ghost drops.
    let edges: Vec<(i64, i64, String, String)> = conn
        .prepare("SELECT a_id, b_id, why, asserted_by FROM memory_link")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(edges.len(), 1);
    let (lo, hi) = if changed_id < target_id {
        (changed_id, target_id)
    } else {
        (target_id, changed_id)
    };
    assert_eq!(edges[0].0, lo);
    assert_eq!(edges[0].1, hi);
    assert_eq!(edges[0].2, links::LEGACY_WHY);
    assert_eq!(edges[0].3, "migration");

    let report = db::meta::get(&conn, "migration.0085.links")
        .unwrap()
        .expect("migration report");
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["legacy_edges"], 1);
    assert_eq!(report["judged_edges"], 0);
    assert_eq!(report["dangling_tokens_dropped"], 1);
    assert!(report.to_string().contains("ghost"), "{report}");
    assert_eq!(report["bodies_stripped"], 2);
    assert_eq!(report["encode_enqueued"], 2);

    // Bodies: active tokens become key text; code spans stay byte-identical.
    let body = |key: &str| -> String {
        conn.query_row("SELECT body FROM memory WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(body("changed"), "see target and `[[target]]` plus ghost");
    assert_eq!(body("target"), "points back changed");
    assert_eq!(body("code-only"), "write `[[target]]` only");
    assert_eq!(body("plain"), "no links here");

    // Versions: one snapshot for each changed row with the pre-strip body and note.
    for (key, original) in [
        ("changed", "see [[target]] and `[[target]]` plus [[ghost]]"),
        ("target", "points back [[changed]]"),
    ] {
        let history =
            ellmephant::store::version::history(&conn, ellmephant::store::links::Kind::Memory, key)
                .unwrap();
        assert_eq!(history.len(), 1, "{key}");
        assert_eq!(history[0].note.as_deref(), Some("strip [[links]]"));
        let snapshot = ellmephant::store::version::read(
            &conn,
            ellmephant::store::links::Kind::Memory,
            key,
            history[0].n,
        )
        .unwrap()
        .unwrap();
        assert_eq!(snapshot["body"], original);
    }
    for key in ["code-only", "plain"] {
        assert!(
            ellmephant::store::version::history(
                &conn,
                ellmephant::store::links::Kind::Memory,
                key,
            )
            .unwrap()
            .is_empty(),
            "{key} did not change and gains no version"
        );
    }

    // Encode queue: exactly the changed rows, with the projection of the NEW body.
    let mut queued: Vec<(String, String)> = conn
        .prepare("SELECT keyslug, content FROM encode_queue ORDER BY keyslug")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    queued.sort();
    let expected_changed = projection::embed_document("changed", "Changed title", &body("changed"));
    let expected_target = projection::embed_document("target", "Target title", &body("target"));
    let mut expected = vec![
        ("memory:changed".to_string(), expected_changed),
        ("memory:target".to_string(), expected_target),
    ];
    expected.sort();
    assert_eq!(queued, expected);
}

#[test]
fn migration_preflight_refuses_a_drifted_edge_set_and_rolls_back() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    downgrade_to_84(&conn);
    add_raw(&conn, "a", "A", "see [[b]]");
    add_raw(&conn, "b", "B", "plain");
    drop(conn);

    let err = db::open(&paths).expect_err("preflight must stop a drifted graph");
    let text = err.to_string();
    assert!(text.contains("migration 0085 preflight failed"), "{text}");
    assert!(text.contains("Refusing to migrate"), "{text}");

    let conn = Connection::open(paths.db()).unwrap();
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 84, "failed migration rolled back");
    let old_table: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='memory_link'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old_table, 1);
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key='a'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(body, "see [[b]]", "body untouched on refusal");
}
