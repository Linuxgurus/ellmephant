//! #489 — 0081 subject identity schema: subject table, subject_id columns/indexes,
//! short_term.about -> subject_key rename, grouping config seeds.

use std::path::Path;

use ellmephant::db::{self, migrate};
use rusqlite::Connection;

mod common;

fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("table_info");
    stmt.query_map([], |r| r.get::<_, String>(1))
        .expect("columns")
        .filter_map(std::result::Result::ok)
        .any(|c| c == column)
}

fn object_exists(conn: &Connection, kind: &str, name: &str) -> bool {
    common::count(
        conn,
        &format!("SELECT count(*) FROM sqlite_master WHERE type='{kind}' AND name='{name}'"),
    ) > 0
}

/// Build the exact pre-0081 schema by replaying migrations 0001..0080, then set user_version 80.
fn open_v80_store() -> (tempfile::TempDir, ellmephant::config::Paths, Connection) {
    let (dir, paths) = common::temp_store();
    paths.ensure().expect("store root");
    let conn = Connection::open(paths.db()).expect("open raw");
    let dir_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<(i32, std::path::PathBuf)> = std::fs::read_dir(&dir_path)
        .expect("migrations dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let version: i32 = name[..4].parse().expect("version prefix");
            (version, p)
        })
        .filter(|(v, _)| *v <= 80)
        .collect();
    files.sort_by_key(|(v, _)| *v);
    for (_, path) in files {
        let sql = std::fs::read_to_string(&path).expect("read migration");
        conn.execute_batch(&sql)
            .unwrap_or_else(|e| panic!("apply {}: {e}", path.display()));
    }
    conn.pragma_update(None, "user_version", 80).unwrap();
    (dir, paths, conn)
}

#[test]
fn migration_0081_migrates_v80_legacy_rows_and_installs_subject_schema() {
    let (_dir, _paths, conn) = open_v80_store();
    assert!(
        column_exists(&conn, "short_term", "about"),
        "fixture starts on pre-0081 short_term.about"
    );
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('legacy-row', 'Legacy row', 'body')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, about, facts, tags) \
         VALUES ('Legacy About Phrase\\nfact', 'stet', 'remember', 'Legacy About Phrase', '[\"fact\"]', '[]')",
        [],
    )
    .unwrap();

    migrate::run(&conn).expect("run 0081");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    assert_eq!(migrate::latest(), 83);

    // Rename: about is gone, subject_key carries the legacy phrase verbatim.
    assert!(!column_exists(&conn, "short_term", "about"));
    assert!(column_exists(&conn, "short_term", "subject_key"));
    let stored: String = conn
        .query_row("SELECT subject_key FROM short_term", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        stored, "Legacy About Phrase",
        "legacy phrase not normalised"
    );

    // subject_id columns + indexes on both memory and short_term; legacy rows null.
    for table in ["memory", "short_term"] {
        assert!(
            column_exists(&conn, table, "subject_id"),
            "{table}.subject_id"
        );
        assert!(
            object_exists(&conn, "index", &format!("{table}_subject")),
            "{table}_subject index"
        );
    }
    let mem_subject: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'legacy-row'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let st_subject: Option<i64> = conn
        .query_row("SELECT subject_id FROM short_term", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mem_subject, None, "legacy memory stays null");
    assert_eq!(st_subject, None, "legacy short_term stays null");

    // subject table shape, accepts a key, rejects a duplicate.
    for column in [
        "id",
        "key",
        "embedding",
        "sum_vec",
        "n",
        "created",
        "updated",
    ] {
        assert!(column_exists(&conn, "subject", column), "subject.{column}");
    }
    conn.execute("INSERT INTO subject (key) VALUES ('jane-doe')", [])
        .unwrap();
    let dup = conn.execute("INSERT INTO subject (key) VALUES ('jane-doe')", []);
    assert!(dup.is_err(), "UNIQUE key must reject a duplicate");

    // short_term_refusal keeps its recorded about column untouched.
    assert!(column_exists(&conn, "short_term_refusal", "about"));

    // Config seeds for grouping threshold and bucket cap.
    let max_distance: String = conn
        .query_row(
            "SELECT value FROM config WHERE key = 'short_term_group_max_distance'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let bucket_cap: String = conn
        .query_row(
            "SELECT value FROM config WHERE key = 'short_term_group_bucket_cap'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(max_distance, "0.52");
    assert_eq!(bucket_cap, "40");
}

#[test]
fn fresh_store_has_subject_schema() {
    let (_dir, paths) = common::temp_store();
    let conn = db::open(&paths).expect("open fresh store");
    assert!(column_exists(&conn, "subject", "key"));
    assert!(column_exists(&conn, "memory", "subject_id"));
    assert!(column_exists(&conn, "short_term", "subject_key"));
    assert!(!column_exists(&conn, "short_term", "about"));
}

#[test]
fn migration_0083_seeds_subject_match_disabled_by_default() {
    let (_dir, paths) = common::temp_store();
    let conn = db::open(&paths).expect("open fresh store");
    let enabled: String = conn
        .query_row(
            "SELECT value FROM config WHERE key = 'subject_match_enabled'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(enabled, "0", "kill switch must ship OFF");
    let max_distance: String = conn
        .query_row(
            "SELECT value FROM config WHERE key = 'subject_high_match_max_distance'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let min_margin: String = conn
        .query_row(
            "SELECT value FROM config WHERE key = 'subject_high_match_min_margin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(max_distance, "0.30");
    assert_eq!(min_margin, "0.05");
}
