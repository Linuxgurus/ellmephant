mod common;

use common::{count, temp_store};
use ellmephant::db;
use ellmephant::db::migrate;
use rusqlite::{Connection, OptionalExtension, params};

fn object_exists(conn: &Connection, kind: &str, name: &str) -> bool {
    count(
        conn,
        &format!("SELECT count(*) FROM sqlite_master WHERE type='{kind}' AND name='{name}'"),
    ) > 0
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("table_info");
    let names = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("columns");
    names
        .filter_map(std::result::Result::ok)
        .any(|c| c == column)
}

fn ensure_legacy_project(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project (
            key TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            goal TEXT NOT NULL DEFAULT '',
            state TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'todo',
            owner TEXT NOT NULL DEFAULT '',
            tags TEXT NOT NULL DEFAULT '',
            mem_preload TEXT NOT NULL DEFAULT '',
            created TEXT NOT NULL DEFAULT (datetime('now')),
            updated TEXT NOT NULL DEFAULT (datetime('now')),
            start_date TEXT NOT NULL DEFAULT '',
            end_date TEXT NOT NULL DEFAULT '',
            asserted_by TEXT,
            last_written_by TEXT,
            CHECK (status IN ('todo', 'active', 'paused', 'done', 'aborted'))
        );",
    )
    .unwrap();
}

fn insert(conn: &Connection, key: &str, title: &str, body: &str) {
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES (?1, ?2, ?3)",
        params![key, title, body],
    )
    .expect("insert memory");
}

fn drop_sent_under(conn: &Connection) {
    let has_mail: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'mail'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    if has_mail > 0 {
        // Undo 0047 first: its index names `read`, and SQLite will not drop an
        // indexed column. Reopening rebuilds the index and the word index.
        let _ = conn.execute("DROP TABLE IF EXISTS mail_fts", []);
        for trigger in ["mail_fts_ai", "mail_fts_ad", "mail_fts_au"] {
            let _ = conn.execute(&format!("DROP TRIGGER IF EXISTS {trigger}"), []);
        }
        let _ = conn.execute("DROP INDEX IF EXISTS idx_mail_inbox", []);
        let _ = conn.execute("ALTER TABLE mail DROP COLUMN sent_under", []);
        let _ = conn.execute("ALTER TABLE mail DROP COLUMN read", []);
    }
    // 0048 adds `keep_until` and its index; a fixture pretending to be older
    // must undo both, or the replay hits a duplicate column.
    let _ = conn.execute("DROP INDEX IF EXISTS idx_memory_keep_until", []);
    let _ = conn.execute("ALTER TABLE memory DROP COLUMN keep_until", []);
    // 0052 adds `from_record` and its index; older fixtures drop both.
    let _ = conn.execute("DROP INDEX IF EXISTS memory_from_record", []);
    let _ = conn.execute("ALTER TABLE memory DROP COLUMN from_record", []);
    // 0054-0058 add the short_term family; older fixtures drop the whole
    // family (DROP TABLE takes its triggers and FTS shadow tables with it).
    for table in [
        "short_term_relearn",
        "short_term_refusal",
        "short_term_vec",
        "short_term_discard_fts",
        "short_term_fts",
        "short_term_discard",
        "short_term",
    ] {
        let _ = conn.execute(&format!("DROP TABLE IF EXISTS {table}"), []);
    }
    let _ = conn.execute("DROP TRIGGER IF EXISTS project_link_cleanup", []);
    let _ = conn.execute("DROP TABLE IF EXISTS project_link", []);
}

#[test]
fn fresh_store_is_at_latest_schema_with_every_object() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");

    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert!(db::migrate::latest() >= 2, "telemetry migration exists");
    assert!(db::migrate::latest() >= 5, "projects migration exists");
    assert!(db::migrate::latest() >= 6, "link-type migration exists");
    assert!(db::migrate::latest() >= 7, "one-home removal exists");
    assert!(db::migrate::latest() >= 8, "encode queue exists");

    for name in ["memory", "memory_link", "meta", "config"] {
        assert!(object_exists(&conn, "table", name), "missing table {name}");
    }
    for name in ["project", "project_link"] {
        assert!(
            !object_exists(&conn, "table", name),
            "retired table {name} remains"
        );
    }
    assert!(!object_exists(&conn, "index", "idx_project_link_to"));
    assert!(!object_exists(&conn, "trigger", "project_link_cleanup"));
    for column in ["set_audience", "read_audience"] {
        assert!(
            column_exists(&conn, "config", column),
            "config.{column} is missing"
        );
    }
    assert!(
        !column_exists(&conn, "config", "granted_by"),
        "config.granted_by should have been dropped by 0066"
    );
    assert!(
        !object_exists(&conn, "table", "config_event"),
        "config_event should have been dropped by 0066"
    );
    assert!(
        !object_exists(&conn, "table", "project_memory"),
        "project_memory should have been dropped by 0007"
    );
    for name in ["active_sudo", "sudoers", "pen_external_id"] {
        assert!(
            !object_exists(&conn, "table", name),
            "{name} should have been dropped by 0066"
        );
    }
    assert!(
        !object_exists(&conn, "table", "memory_triage"),
        "memory_triage should have been dropped by 0070"
    );
    assert!(
        object_exists(&conn, "table", "memory_fts"),
        "the word index is now part of the schema (0017)"
    );
    for name in ["tag", "memory_tag"] {
        assert!(
            !object_exists(&conn, "table", name),
            "{name} should not exist"
        );
    }
    assert!(
        column_exists(&conn, "memory_link", "to_type"),
        "memory_link.to_type is missing"
    );
    assert!(
        object_exists(&conn, "index", "idx_link_to"),
        "missing index"
    );
    assert!(column_exists(&conn, "memory_link", "rel"));
    assert!(!column_exists(&conn, "memory", "recheck_by"));
    for column in ["asserted_by", "asserted_at"] {
        assert!(
            !column_exists(&conn, "memory_link", column),
            "memory_link.{column} should have been dropped by 0068"
        );
    }
    for index in [
        "idx_memory_recheck_by",
        "idx_project_recheck_by",
        "idx_memory_link_rel",
    ] {
        assert!(
            !object_exists(&conn, "index", index),
            "{index} should have been dropped by 0068"
        );
    }
    for name in [
        "short_term",
        "short_term_discard",
        "short_term_fts",
        "short_term_discard_fts",
        "short_term_refusal",
        "short_term_relearn",
    ] {
        assert!(
            object_exists(&conn, "table", name),
            "{name} should have been restored by 0078"
        );
    }
    assert!(paths.db().exists(), "memory.db was not created");
}

#[test]
fn a_pre_0066_store_drops_config_granted_by_and_config_event_and_keeps_rows() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    conn.execute(
        "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
        [],
    )
    .unwrap();
    conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
        .unwrap();
    conn.execute_batch(
        "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
         ALTER TABLE project ADD COLUMN recheck_by TEXT;
         ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
         ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
         CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
         CREATE INDEX idx_project_recheck_by ON project(recheck_by);
         CREATE INDEX idx_memory_link_rel ON memory_link(rel);",
    )
    .unwrap();
    conn.execute("DROP TABLE channel_read", []).unwrap();
    for column in [
        "members TEXT NOT NULL DEFAULT 'open'",
        "gate TEXT NOT NULL DEFAULT 'none'",
        "grace_secs INTEGER NOT NULL DEFAULT 0",
        "clock TEXT NOT NULL DEFAULT 'delivery'",
        "misses_to_gate INTEGER NOT NULL DEFAULT 1",
        "lock_max_secs INTEGER NOT NULL DEFAULT 0",
        "keep_secs INTEGER NOT NULL DEFAULT 0",
    ] {
        conn.execute(&format!("ALTER TABLE channel ADD COLUMN {column}"), [])
            .unwrap();
    }
    conn.execute_batch(
        "CREATE TABLE channel_member (channel TEXT, pen_id INTEGER, state TEXT, PRIMARY KEY (channel, pen_id));
         CREATE TABLE channel_boundary (pen_id INTEGER PRIMARY KEY, boundary TEXT, at TEXT);
         CREATE TABLE channel_boundary_event (id INTEGER PRIMARY KEY, pen_id INTEGER, boundary TEXT, turn_id TEXT, counted INTEGER, at TEXT);
         CREATE TABLE channel_event (id INTEGER PRIMARY KEY, at TEXT, channel TEXT, pen_id INTEGER, action TEXT, was TEXT, now TEXT);
         CREATE TABLE channel_delivery (
             seq INTEGER NOT NULL,
             pen_id INTEGER NOT NULL,
             available_at TEXT NOT NULL,
             presented_at TEXT,
             fetched_at TEXT,
             misses INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (seq, pen_id)
         );",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO config (key, value, set_audience, read_audience, source)
         VALUES ('kept', 'v', 'pen:estate', 'public', 'before 0066')",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 65).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert!(!column_exists(&conn, "config", "granted_by"));
    assert!(!object_exists(&conn, "table", "config_event"));
    assert!(!object_exists(&conn, "index", "config_event_key"));
    assert_eq!(
        count(&conn, "SELECT count(*) FROM config WHERE key = 'kept'"),
        1,
        "dropping the column must keep the config row"
    );
}

#[test]
fn migration_71_drops_existing_short_term_rows_and_0078_restores_the_tables() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    insert(&conn, "keep-me", "Kept", "survives queue drop");
    conn.execute_batch(
        "DROP TABLE IF EXISTS short_term;
         DROP TABLE IF EXISTS short_term_discard;
         DROP TABLE IF EXISTS short_term_fts;
         DROP TABLE IF EXISTS short_term_discard_fts;
         DROP TABLE IF EXISTS short_term_refusal;
         DROP TABLE IF EXISTS short_term_relearn;
         DROP TABLE IF EXISTS short_term_vec;
         CREATE TABLE short_term (id INTEGER PRIMARY KEY, information TEXT, encoded_at TEXT);
         CREATE TABLE short_term_discard (id INTEGER PRIMARY KEY, information TEXT);
         CREATE VIRTUAL TABLE short_term_fts USING fts5(information);
         CREATE VIRTUAL TABLE short_term_discard_fts USING fts5(information);
         CREATE TABLE short_term_refusal (id INTEGER PRIMARY KEY);
         CREATE TABLE short_term_relearn (id INTEGER PRIMARY KEY);
         CREATE VIRTUAL TABLE short_term_vec USING vec0(
             vector_id INTEGER PRIMARY KEY,
             embedding float[4] distance_metric=cosine
         );
         INSERT INTO short_term (information) VALUES ('queued fact');
         INSERT INTO short_term_discard (information) VALUES ('discarded fact');
         INSERT INTO short_term_refusal DEFAULT VALUES;
         INSERT INTO short_term_relearn DEFAULT VALUES;",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 70).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0071 through 0078");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert_eq!(
        count(&conn, "SELECT count(*) FROM short_term"),
        0,
        "0071 dropped the pre-0078 queue rows"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM short_term_discard"),
        0,
        "0071 dropped the pre-0078 discard rows"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory WHERE key = 'keep-me'"),
        1,
        "dropping the queue must not touch truth rows"
    );
}

#[test]
fn a_pre_0072_store_retires_short_term_enabled_pens_and_keeps_other_config_rows() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    conn.execute(
        "INSERT INTO config (key, value, set_audience, read_audience, source)
         VALUES ('short_term_enabled_pens', 'stet', 'pen:estate', 'public', 'before 0072')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO config (key, value, set_audience, read_audience, source)
         VALUES ('kept', 'v', 'pen:estate', 'public', 'before 0072')",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 71).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM config WHERE key = 'short_term_enabled_pens'"
        ),
        0,
        "the retired short-term flag row is gone"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM config WHERE key = 'kept'"),
        1,
        "retiring the flag leaves other config rows alone"
    );
}

#[test]
fn a_pre_0074_store_keeps_its_project_through_the_fold() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    conn.execute(
        "INSERT INTO project (key, title, state) VALUES ('kept', 'Kept', 'see [[ghost]]')",
        [],
    )
    .unwrap();
    conn.execute("DROP TRIGGER IF EXISTS project_link_cleanup", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS project_link", [])
        .unwrap();
    conn.pragma_update(None, "user_version", 73).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0074 through 0077");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert!(!object_exists(&conn, "table", "project_link"));
    assert!(!object_exists(&conn, "table", "project"));
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory WHERE key = 'kept' AND tags LIKE '%project%'"
        ),
        1,
        "the project became a project-tagged memory before the tables were dropped"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory WHERE key = 'kept'"),
        1
    );
}

#[test]
fn the_recess_rows_are_retired_and_a_reopen_does_not_resurrect_them() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();

    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM config WHERE key IN
                ('recess_daily_seconds','recess_sitting_seconds','recess_daily_grant_at')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        rows, 0,
        "the recess policy lives in brain.db; a second copy here is the copy nobody updates"
    );

    drop(conn);
    let conn = db::open(&paths).expect("reopen");
    let again: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM config WHERE key LIKE 'recess_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(again, 0, "a reopen must not put the retired rows back");
}

#[test]
fn pragmas_are_applied() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();

    let fk: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1, "foreign_keys must be ON");

    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
}

#[test]
fn migrations_are_idempotent_across_reopen() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).unwrap();
    insert(&conn, "keep-me", "Kept", "survives reopen");
    drop(conn);

    let conn = db::open(&paths).expect("second open");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 1);
}

#[test]
fn a_v65_store_loses_the_consistency_schema_on_open() {
    let (_dir, paths) = temp_store();
    {
        let conn = db::open(&paths).unwrap();
        ensure_legacy_project(&conn);
        conn.execute(
            "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
            [],
        )
        .unwrap();
        conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
            .unwrap();
        conn.execute_batch(
            "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
             ALTER TABLE project ADD COLUMN recheck_by TEXT;
             ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
             ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
             CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
             CREATE INDEX idx_project_recheck_by ON project(recheck_by);
             CREATE INDEX idx_memory_link_rel ON memory_link(rel);",
        )
        .unwrap();
        conn.execute("DROP TABLE channel_read", []).unwrap();
        for column in [
            "members TEXT NOT NULL DEFAULT 'open'",
            "gate TEXT NOT NULL DEFAULT 'none'",
            "grace_secs INTEGER NOT NULL DEFAULT 0",
            "clock TEXT NOT NULL DEFAULT 'delivery'",
            "misses_to_gate INTEGER NOT NULL DEFAULT 1",
            "lock_max_secs INTEGER NOT NULL DEFAULT 0",
            "keep_secs INTEGER NOT NULL DEFAULT 0",
        ] {
            conn.execute(&format!("ALTER TABLE channel ADD COLUMN {column}"), [])
                .unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE channel_member (channel TEXT, pen_id INTEGER, state TEXT, PRIMARY KEY (channel, pen_id));
             CREATE TABLE channel_boundary (pen_id INTEGER PRIMARY KEY, boundary TEXT, at TEXT);
             CREATE TABLE channel_boundary_event (id INTEGER PRIMARY KEY, pen_id INTEGER, boundary TEXT, turn_id TEXT, counted INTEGER, at TEXT);
             CREATE TABLE channel_event (id INTEGER PRIMARY KEY, at TEXT, channel TEXT, pen_id INTEGER, action TEXT, was TEXT, now TEXT);
             CREATE TABLE channel_delivery (
                 seq INTEGER NOT NULL,
                 pen_id INTEGER NOT NULL,
                 available_at TEXT NOT NULL,
                 presented_at TEXT,
                 fetched_at TEXT,
                 misses INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (seq, pen_id)
             );",
        )
        .unwrap();
        insert(&conn, "kept", "Kept", "still here");
        conn.execute(
            "INSERT INTO memory_link (from_id, to_key, to_type, rel, asserted_by)
             SELECT id, 'ghost', 'memory', 'see', 'james' FROM memory WHERE key = 'kept'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE memory SET recheck_by = '2030-01-01' WHERE key = 'kept'",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 65).unwrap();
    }

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert!(!column_exists(&conn, "memory", "recheck_by"));
    for column in ["asserted_by", "asserted_at"] {
        assert!(
            !column_exists(&conn, "memory_link", column),
            "memory_link.{column}"
        );
    }
    for index in [
        "idx_memory_recheck_by",
        "idx_project_recheck_by",
        "idx_memory_link_rel",
    ] {
        assert!(!object_exists(&conn, "index", index), "{index}");
    }
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link WHERE to_key = 'ghost' AND rel = 'see'"
        ),
        1,
        "ordinary links survive the upgrade"
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 1);
}

#[test]
fn a_v4_store_gains_the_project_tables_on_open() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).unwrap();
    insert(&conn, "keep-me", "Kept", "survives the upgrade");
    conn.execute("DROP TABLE IF EXISTS project", []).unwrap();
    conn.execute("ALTER TABLE memory_link DROP COLUMN to_type", [])
        .unwrap();
    conn.execute("DROP TABLE encode_queue", []).unwrap();
    conn.execute("DROP TABLE memory_version", []).unwrap();
    conn.execute("DROP TABLE claim", []).unwrap();
    conn.execute("DROP TABLE mail", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS mail_cursor", [])
        .unwrap();
    conn.execute("DROP INDEX IF EXISTS idx_memory_asserted_by", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN asserted_by", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN origin", [])
        .unwrap();
    conn.execute(
        "ALTER TABLE memory ADD COLUMN coherent INTEGER CHECK (coherent IN (0, 1) OR coherent IS NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "ALTER TABLE memory ADD COLUMN doc_hash TEXT NOT NULL DEFAULT ''",
        [],
    )
    .unwrap();
    for t in ["memory_fts_ai", "memory_fts_ad", "memory_fts_au"] {
        conn.execute(&format!("DROP TRIGGER IF EXISTS {t}"), [])
            .unwrap();
    }
    conn.execute("DROP TABLE memory_fts", []).unwrap();
    conn.execute("DROP INDEX IF EXISTS memory_audience", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN audience", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN edited_by", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS config", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS pen_external_id", [])
        .unwrap();
    conn.execute("DROP TABLE pen", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS active_sudo", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS sudoers", []).unwrap();
    conn.execute("DROP INDEX IF EXISTS memory_owner", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN owner", [])
        .unwrap();
    conn.execute("DROP TABLE pen_event", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS private_read", [])
        .unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS channel_boundary;
         DROP TABLE IF EXISTS channel_boundary_event;
         DROP TABLE IF EXISTS channel_event;
         DROP TABLE IF EXISTS channel_delivery;
         DROP TABLE IF EXISTS channel_read;
         DROP TABLE IF EXISTS channel_message;
         DROP TABLE IF EXISTS channel_member;
         DROP TABLE IF EXISTS channel;
         DROP TABLE IF EXISTS mail_surrogate;
         DROP TABLE IF EXISTS claim_release_log;
         DROP TABLE IF EXISTS pen_credential;
         DROP TABLE IF EXISTS memory_fold;

         DROP TABLE IF EXISTS config;",
    )
    .unwrap();
    drop_sent_under(&conn);
    conn.pragma_update(None, "user_version", 4).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    assert!(
        !object_exists(&conn, "table", "project"),
        "project table retired"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory"),
        1,
        "an upgrade must not touch stored rows"
    );
}

#[test]
fn a_v5_store_gets_bare_keys_and_typed_edges() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    conn.execute("ALTER TABLE memory_link DROP COLUMN to_type", [])
        .unwrap();
    insert(&conn, "source", "Source", "points at [[prj-chronos]]");
    let from_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO project (key, title) VALUES ('prj-chronos', 'Chronos')",
        [],
    )
    .unwrap();
    conn.execute(
        "CREATE TABLE project_memory (memory_key TEXT PRIMARY KEY, project_key TEXT NOT NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO project_memory (memory_key, project_key) VALUES ('source', 'prj-chronos')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, rel) VALUES (?1, 'prj-chronos', 'see')",
        params![from_id],
    )
    .unwrap();
    for t in ["memory_fts_ai", "memory_fts_ad", "memory_fts_au"] {
        conn.execute(&format!("DROP TRIGGER IF EXISTS {t}"), [])
            .unwrap();
    }
    conn.execute("DROP TABLE memory_fts", []).unwrap();
    conn.execute("DROP INDEX IF EXISTS memory_audience", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN audience", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN edited_by", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS config", []).unwrap();
    conn.execute("DROP TABLE pen", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS active_sudo", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS sudoers", []).unwrap();
    conn.execute("DROP INDEX IF EXISTS memory_owner", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN owner", [])
        .unwrap();
    conn.execute("DROP TABLE pen_event", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS private_read", [])
        .unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS channel_boundary;
         DROP TABLE IF EXISTS channel_boundary_event;
         DROP TABLE IF EXISTS channel_event;
         DROP TABLE IF EXISTS channel_delivery;
         DROP TABLE IF EXISTS channel_read;
         DROP TABLE IF EXISTS channel_message;
         DROP TABLE IF EXISTS channel_member;
         DROP TABLE IF EXISTS channel;
         DROP TABLE IF EXISTS mail_surrogate;
         DROP TABLE IF EXISTS claim_release_log;
         DROP TABLE IF EXISTS pen_credential;
         DROP TABLE IF EXISTS memory_fold;

         DROP TABLE IF EXISTS config;",
    )
    .unwrap();
    drop_sent_under(&conn);
    ensure_legacy_project(&conn);
    conn.execute("DROP TABLE IF EXISTS pen_external_id", [])
        .unwrap();
    conn.pragma_update(None, "user_version", 5).unwrap();
    conn.execute("DROP TABLE encode_queue", []).unwrap();
    conn.execute("DROP TABLE memory_version", []).unwrap();
    conn.execute("DROP TABLE claim", []).unwrap();
    conn.execute("DROP TABLE mail", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS mail_cursor", [])
        .unwrap();
    conn.execute("DROP INDEX IF EXISTS idx_memory_asserted_by", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN asserted_by", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN origin", [])
        .unwrap();
    conn.execute(
        "ALTER TABLE memory ADD COLUMN coherent INTEGER CHECK (coherent IN (0, 1) OR coherent IS NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "ALTER TABLE memory ADD COLUMN doc_hash TEXT NOT NULL DEFAULT ''",
        [],
    )
    .unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert!(
        !object_exists(&conn, "table", "project"),
        "project table retired"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link WHERE to_key = 'chronos' AND to_type = 'memory'"
        ),
        1,
        "the migrated edge is an ordinary memory edge"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory WHERE key = 'chronos' AND tags LIKE '%project%'"
        ),
        1,
        "the project was folded into a tagged memory"
    );
    assert!(
        !object_exists(&conn, "table", "project_memory"),
        "0007 dropped the one-home table on the way through"
    );
    assert!(
        ellmephant::store::links::dangling(
            &conn,
            &ellmephant::store::audience::Reader::everything()
        )
        .unwrap()
        .is_empty(),
        "the target exists, so nothing dangles"
    );
}

#[test]
fn memory_keeps_tags_and_no_scope_or_type() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    conn.execute(
        "INSERT INTO memory (key, title, body, tags) VALUES ('a', 'T', 'B', 'k8s,infra')",
        [],
    )
    .unwrap();

    let tags: String = conn
        .query_row("SELECT tags FROM memory WHERE key = 'a'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tags, "k8s,infra");

    assert!(
        !column_exists(&conn, "memory", "encode_hash"),
        "the truth table carries no derived stamp"
    );
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('c', 'T', 'B')",
        [],
    )
    .unwrap();
    let tags: String = conn
        .query_row("SELECT tags FROM memory WHERE key = 'c'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tags, "");
}

#[test]
fn deleting_a_memory_cascades_to_links() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();

    insert(&conn, "a", "Anchor", "see [[ghost]]");
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, rel)
         SELECT id, 'ghost', 'see' FROM memory WHERE key = 'a'",
        [],
    )
    .unwrap();

    conn.execute("DELETE FROM memory WHERE key = 'a'", [])
        .unwrap();

    assert_eq!(count(&conn, "SELECT count(*) FROM memory_link"), 0);
}

#[test]
fn key_is_unique() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();

    insert(&conn, "dup", "One", "body");
    let err = conn.execute(
        "INSERT INTO memory (key, title, body) VALUES ('dup', 'Two', 'body')",
        [],
    );
    assert!(
        err.is_err(),
        "duplicate keys must be rejected by the UNIQUE constraint"
    );
}

#[test]
fn a_v20_store_gains_the_pen_registry_on_open() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();

    insert(&conn, "said-by-stet", "Said by stet", "body");
    conn.execute(
        "UPDATE memory SET asserted_by = 'stet' WHERE key = 'said-by-stet'",
        [],
    )
    .unwrap();
    insert(&conn, "said-by-a-finger", "Said by a finger", "body");
    conn.execute(
        "UPDATE memory SET asserted_by = 'stet/finger-3' WHERE key = 'said-by-a-finger'",
        [],
    )
    .unwrap();

    conn.execute("DROP INDEX IF EXISTS memory_version_editor", [])
        .unwrap();
    conn.execute("ALTER TABLE memory_version DROP COLUMN edited_by", [])
        .unwrap();
    conn.execute("ALTER TABLE memory_version DROP COLUMN synthetic", [])
        .unwrap();
    conn.execute(
        "ALTER TABLE memory RENAME COLUMN edited_by TO last_written_by",
        [],
    )
    .unwrap();
    conn.execute("DROP TABLE IF EXISTS config", []).unwrap();
    conn.execute("DROP TABLE pen", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS active_sudo", [])
        .unwrap();
    conn.execute("DROP TABLE IF EXISTS sudoers", []).unwrap();
    conn.execute("DROP INDEX IF EXISTS memory_owner", [])
        .unwrap();
    conn.execute("ALTER TABLE memory DROP COLUMN owner", [])
        .unwrap();
    conn.execute("DROP TABLE pen_event", []).unwrap();
    conn.execute("DROP TABLE IF EXISTS private_read", [])
        .unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS channel_boundary;
         DROP TABLE IF EXISTS channel_boundary_event;
         DROP TABLE IF EXISTS channel_event;
         DROP TABLE IF EXISTS channel_delivery;
         DROP TABLE IF EXISTS channel_read;
         DROP TABLE IF EXISTS channel_message;
         DROP TABLE IF EXISTS channel_member;
         DROP TABLE IF EXISTS channel;
         DROP TABLE IF EXISTS mail_surrogate;
         DROP TABLE IF EXISTS claim_release_log;
         DROP TABLE IF EXISTS pen_credential;
         DROP TABLE IF EXISTS memory_fold;

         DROP TABLE IF EXISTS config;",
    )
    .unwrap();
    drop_sent_under(&conn);
    ensure_legacy_project(&conn);
    conn.execute("DROP TABLE IF EXISTS pen_external_id", [])
        .unwrap();
    conn.execute("PRAGMA user_version = 20", []).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());

    assert_eq!(
        count(&conn, "SELECT count(*) FROM pen WHERE name = 'stet'"),
        1
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM pen WHERE name = 'stet/finger-3'"
        ),
        1
    );

    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM pen WHERE name = 'stet/finger-3' AND kind = 'self' AND parent_id IS NULL"
        ),
        1,
        "a slash is an address, never a permission"
    );

    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM pen WHERE ceased_at IS NOT NULL"
        ),
        0
    );
}

#[test]
fn a_v65_store_drops_memory_triage_on_open() {
    let (_dir, paths) = temp_store();
    {
        let conn = db::open(&paths).unwrap();
        ensure_legacy_project(&conn);
        conn.execute(
            "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
            [],
        )
        .unwrap();
        conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
            .unwrap();
        conn.execute_batch(
            "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
             ALTER TABLE project ADD COLUMN recheck_by TEXT;
             ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
             ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
             CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
             CREATE INDEX idx_project_recheck_by ON project(recheck_by);
             CREATE INDEX idx_memory_link_rel ON memory_link(rel);",
        )
        .unwrap();
        conn.execute("DROP TABLE channel_read", []).unwrap();
        for column in [
            "members TEXT NOT NULL DEFAULT 'open'",
            "gate TEXT NOT NULL DEFAULT 'none'",
            "grace_secs INTEGER NOT NULL DEFAULT 0",
            "clock TEXT NOT NULL DEFAULT 'delivery'",
            "misses_to_gate INTEGER NOT NULL DEFAULT 1",
            "lock_max_secs INTEGER NOT NULL DEFAULT 0",
            "keep_secs INTEGER NOT NULL DEFAULT 0",
        ] {
            conn.execute(&format!("ALTER TABLE channel ADD COLUMN {column}"), [])
                .unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE channel_member (channel TEXT, pen_id INTEGER, state TEXT, PRIMARY KEY (channel, pen_id));
             CREATE TABLE channel_boundary (pen_id INTEGER PRIMARY KEY, boundary TEXT, at TEXT);
             CREATE TABLE channel_boundary_event (id INTEGER PRIMARY KEY, pen_id INTEGER, boundary TEXT, turn_id TEXT, counted INTEGER, at TEXT);
             CREATE TABLE channel_event (id INTEGER PRIMARY KEY, at TEXT, channel TEXT, pen_id INTEGER, action TEXT, was TEXT, now TEXT);
             CREATE TABLE channel_delivery (
                 seq INTEGER NOT NULL,
                 pen_id INTEGER NOT NULL,
                 available_at TEXT NOT NULL,
                 presented_at TEXT,
                 fetched_at TEXT,
                 misses INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (seq, pen_id)
             );",
        )
        .unwrap();
        conn.execute_batch(include_str!("../migrations/0051_memory_triage.sql"))
            .unwrap();
        conn.execute(
            "INSERT INTO memory_triage (key_a, key_b, hash_a, hash_b, verdict, asserted_by)
             VALUES ('a', 'b', 'h1', 'h2', 'leave', 'tester')",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 65).unwrap();
    }

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    assert!(
        !object_exists(&conn, "table", "memory_triage"),
        "0070 drops the unused triage ledger"
    );
}

#[test]
fn a_store_ahead_of_this_binary_can_only_be_entered_deliberately() {
    let (_dir, paths) = temp_store();
    {
        let conn = db::open(&paths).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }

    let conn = Connection::open(paths.db()).unwrap();
    let err = migrate::run_with(&conn, false).expect_err("a rollback must be refused by default");
    let text = format!("{err}");
    assert!(
        text.contains("STORE IS NEWER") && text.contains("ROLLBACK") || text.contains("rollback"),
        "the refusal must name the direction, not just the number: {text}"
    );
    assert!(
        text.contains(migrate::ALLOW_STORE_AHEAD),
        "and it must name the escape: {text}"
    );

    migrate::run_with(&conn, true).expect("the rollback override must work");
    assert_eq!(migrate::version(&conn).unwrap(), 99, "untouched");
}

#[test]
fn a_ghost_pen_called_anonymous_is_repaired_not_preserved() {
    let (_dir, paths) = temp_store();

    let conn = db::open(&paths).expect("open");
    ensure_legacy_project(&conn);
    conn.execute(
        "INSERT INTO memory (key, title, body, created, updated, asserted_by, owner, audience)
         VALUES ('ghosted', 't', 'b', datetime('now'), datetime('now'), 'anonymous',
                 (SELECT id FROM pen WHERE name = 'anonymous'), 'public')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pen_event (key, action, pen_id) VALUES ('ghosted', 'adopt',
            (SELECT id FROM pen WHERE name = 'anonymous'))",
        [],
    )
    .unwrap();
    conn.execute("DROP TABLE IF EXISTS private_read", [])
        .unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS channel_boundary;
         DROP TABLE IF EXISTS channel_boundary_event;
         DROP TABLE IF EXISTS channel_event;
         DROP TABLE IF EXISTS channel_delivery;
         DROP TABLE IF EXISTS channel_read;
         DROP TABLE IF EXISTS channel_message;
         DROP TABLE IF EXISTS channel_member;
         DROP TABLE IF EXISTS channel;
         DROP TABLE IF EXISTS mail_surrogate;
         DROP TABLE IF EXISTS claim_release_log;
         DROP TABLE IF EXISTS pen_credential;
         DROP TABLE IF EXISTS memory_fold;

         DROP TABLE IF EXISTS config;",
    )
    .unwrap();
    drop_sent_under(&conn);
    ensure_legacy_project(&conn);
    conn.execute("DROP TABLE IF EXISTS pen_external_id", [])
        .unwrap();
    conn.execute("ALTER TABLE pen DROP COLUMN frozen_by", [])
        .unwrap();
    conn.execute("ALTER TABLE pen DROP COLUMN frozen_at", [])
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE sudoers (
             id                INTEGER PRIMARY KEY AUTOINCREMENT,
             powerful          INTEGER NOT NULL REFERENCES pen(id),
             weak              INTEGER NOT NULL REFERENCES pen(id),
             max_duration_secs INTEGER NOT NULL CHECK (max_duration_secs > 0 AND max_duration_secs <= 86400),
             source            TEXT NOT NULL,
             granted_at        TEXT NOT NULL DEFAULT (datetime('now')),
             CHECK (powerful <> weak),
             UNIQUE (powerful, weak)
         );
         CREATE TABLE active_sudo (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             powerful   INTEGER NOT NULL REFERENCES pen(id),
             weak       INTEGER NOT NULL REFERENCES pen(id),
             started_at TEXT NOT NULL DEFAULT (datetime('now')),
             expires_at TEXT NOT NULL,
             via        INTEGER REFERENCES active_sudo(id),
             source     TEXT NOT NULL CHECK (source IN ('policy', 'lend')),
             CHECK (powerful <> weak)
         );",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 24).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    let ghost: i64 = conn
        .query_row(
            "SELECT count(*) FROM pen WHERE lower(name) = 'anonymous'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        ghost, 0,
        "`anonymous` is a value meaning nobody, never a pen"
    );

    let owner: Option<i64> = conn
        .query_row("SELECT owner FROM memory WHERE key = 'ghosted'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        owner, None,
        "un-owning restores the question rather than answering it"
    );

    let dangling: i64 = conn
        .query_row("SELECT count(*) FROM pen_event WHERE pen_id IS NOT NULL AND pen_id NOT IN (SELECT id FROM pen)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dangling, 0);
}

#[test]
fn a_v65_store_drops_borrowed_authority_tables_and_borrowed_read_rows() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    ensure_legacy_project(&conn);
    conn.execute(
        "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
        [],
    )
    .unwrap();
    conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
        .unwrap();
    conn.execute_batch(
        "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
         ALTER TABLE project ADD COLUMN recheck_by TEXT;
         ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
         ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
         CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
         CREATE INDEX idx_project_recheck_by ON project(recheck_by);
         CREATE INDEX idx_memory_link_rel ON memory_link(rel);",
    )
    .unwrap();
    conn.execute("DROP TABLE channel_read", []).unwrap();
    for column in [
        "members TEXT NOT NULL DEFAULT 'open'",
        "gate TEXT NOT NULL DEFAULT 'none'",
        "grace_secs INTEGER NOT NULL DEFAULT 0",
        "clock TEXT NOT NULL DEFAULT 'delivery'",
        "misses_to_gate INTEGER NOT NULL DEFAULT 1",
        "lock_max_secs INTEGER NOT NULL DEFAULT 0",
        "keep_secs INTEGER NOT NULL DEFAULT 0",
    ] {
        conn.execute(&format!("ALTER TABLE channel ADD COLUMN {column}"), [])
            .unwrap();
    }
    conn.execute_batch(
        "CREATE TABLE channel_member (channel TEXT, pen_id INTEGER, state TEXT, PRIMARY KEY (channel, pen_id));
         CREATE TABLE channel_boundary (pen_id INTEGER PRIMARY KEY, boundary TEXT, at TEXT);
         CREATE TABLE channel_boundary_event (id INTEGER PRIMARY KEY, pen_id INTEGER, boundary TEXT, turn_id TEXT, counted INTEGER, at TEXT);
         CREATE TABLE channel_event (id INTEGER PRIMARY KEY, at TEXT, channel TEXT, pen_id INTEGER, action TEXT, was TEXT, now TEXT);
         CREATE TABLE channel_delivery (
             seq INTEGER NOT NULL,
             pen_id INTEGER NOT NULL,
             available_at TEXT NOT NULL,
             presented_at TEXT,
             fetched_at TEXT,
             misses INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (seq, pen_id)
         );",
    )
    .unwrap();
    conn.execute_batch(
        "DROP TABLE private_read;
         CREATE TABLE private_read (
             id     INTEGER PRIMARY KEY AUTOINCREMENT,
             at     TEXT NOT NULL DEFAULT (datetime('now')),
             pen    TEXT NOT NULL,
             key    TEXT,
             reason TEXT NOT NULL CHECK (reason IN ('subtree', 'search', 'forensic', 'borrowed')),
             detail TEXT
         );
         CREATE INDEX private_read_at ON private_read(at);
         CREATE INDEX private_read_pen ON private_read(pen, at);
         INSERT INTO private_read (pen, key, reason) VALUES ('james', 'k1', 'subtree');
         INSERT INTO private_read (pen, key, reason) VALUES ('james', 'k2', 'borrowed');
         CREATE TABLE sudoers (
             id                INTEGER PRIMARY KEY AUTOINCREMENT,
             powerful          INTEGER NOT NULL REFERENCES pen(id),
             weak              INTEGER NOT NULL REFERENCES pen(id),
             max_duration_secs INTEGER NOT NULL CHECK (max_duration_secs > 0 AND max_duration_secs <= 86400),
             source            TEXT NOT NULL,
             granted_at        TEXT NOT NULL DEFAULT (datetime('now')),
             CHECK (powerful <> weak),
             UNIQUE (powerful, weak)
         );
         CREATE TABLE active_sudo (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             powerful   INTEGER NOT NULL REFERENCES pen(id),
             weak       INTEGER NOT NULL REFERENCES pen(id),
             started_at TEXT NOT NULL DEFAULT (datetime('now')),
             expires_at TEXT NOT NULL,
             via        INTEGER REFERENCES active_sudo(id),
             source     TEXT NOT NULL CHECK (source IN ('policy', 'lend')),
             CHECK (powerful <> weak)
         );
         CREATE TABLE pen_external_id (
             id        INTEGER PRIMARY KEY AUTOINCREMENT,
             pen_id    INTEGER NOT NULL REFERENCES pen(id) ON DELETE CASCADE,
             namespace TEXT NOT NULL CHECK (length(trim(namespace)) > 0),
             name      TEXT NOT NULL CHECK (length(trim(name)) > 0),
             declared  TEXT NOT NULL DEFAULT (datetime('now')),
             UNIQUE(namespace, name)
         );
         PRAGMA user_version = 65;",
    )
    .unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen and migrate");
    assert_eq!(db::migrate::version(&conn).unwrap(), db::migrate::latest());
    for table in ["active_sudo", "sudoers", "pen_external_id"] {
        assert!(
            !object_exists(&conn, "table", table),
            "{table} should be dropped by 0067"
        );
    }
    assert_eq!(
        count(&conn, "SELECT count(*) FROM private_read"),
        1,
        "borrowed read rows are deleted, other audit rows stay"
    );
    let reason: String = conn
        .query_row("SELECT reason FROM private_read", [], |r| r.get(0))
        .unwrap();
    assert_eq!(reason, "subtree");
    let err = conn
        .execute(
            "INSERT INTO private_read (pen, key, reason) VALUES ('james', 'k3', 'borrowed')",
            [],
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("CHECK"),
        "the rebuilt table refuses borrowed again: {err}"
    );
}

#[test]
fn a_v65_store_drops_the_channel_ledger_and_seeds_a_read_position() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    ensure_legacy_project(&conn);
    conn.execute(
        "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
        [],
    )
    .unwrap();
    conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
        .unwrap();
    conn.execute_batch(
        "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
         ALTER TABLE project ADD COLUMN recheck_by TEXT;
         ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
         ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
         CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
         CREATE INDEX idx_project_recheck_by ON project(recheck_by);
         CREATE INDEX idx_memory_link_rel ON memory_link(rel);",
    )
    .unwrap();
    conn.execute("DROP TABLE channel_read", []).unwrap();
    for column in [
        "members TEXT NOT NULL DEFAULT 'open'",
        "gate TEXT NOT NULL DEFAULT 'none'",
        "grace_secs INTEGER NOT NULL DEFAULT 0",
        "clock TEXT NOT NULL DEFAULT 'delivery'",
        "misses_to_gate INTEGER NOT NULL DEFAULT 1",
        "lock_max_secs INTEGER NOT NULL DEFAULT 0",
        "keep_secs INTEGER NOT NULL DEFAULT 0",
    ] {
        conn.execute(&format!("ALTER TABLE channel ADD COLUMN {column}"), [])
            .unwrap();
    }
    conn.execute_batch(
        "CREATE TABLE channel_member (channel TEXT, pen_id INTEGER, state TEXT, PRIMARY KEY (channel, pen_id));
         CREATE TABLE channel_boundary (pen_id INTEGER PRIMARY KEY, boundary TEXT, at TEXT);
         CREATE TABLE channel_boundary_event (id INTEGER PRIMARY KEY, pen_id INTEGER, boundary TEXT, turn_id TEXT, counted INTEGER, at TEXT);
         CREATE TABLE channel_event (id INTEGER PRIMARY KEY, at TEXT, channel TEXT, pen_id INTEGER, action TEXT, was TEXT, now TEXT);
         CREATE TABLE channel_delivery (
             seq INTEGER NOT NULL,
             pen_id INTEGER NOT NULL,
             available_at TEXT NOT NULL,
             presented_at TEXT,
             fetched_at TEXT,
             misses INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (seq, pen_id)
         );",
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO pen (name, kind, parent_id) VALUES ('reader', 'self', (SELECT id FROM pen WHERE name = 'estate'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('other', 'self', (SELECT id FROM pen WHERE name = 'estate'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('reader2', 'self', (SELECT id FROM pen WHERE name = 'estate'));
         INSERT INTO channel_message (channel, pen_id, body) VALUES ('general', (SELECT id FROM pen WHERE name = 'other'), 'one');
         INSERT INTO channel_message (channel, pen_id, body) VALUES ('general', (SELECT id FROM pen WHERE name = 'other'), 'two');
         INSERT INTO channel_message (channel, pen_id, body) VALUES ('changes', (SELECT id FROM pen WHERE name = 'other'), 'three');",
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO channel_delivery (seq, pen_id, available_at, fetched_at) VALUES
            (1, (SELECT id FROM pen WHERE name = 'reader'), datetime('now'), datetime('now')),
            (2, (SELECT id FROM pen WHERE name = 'reader'), datetime('now'), NULL),
            (2, (SELECT id FROM pen WHERE name = 'reader2'), datetime('now'), datetime('now')),
            (3, (SELECT id FROM pen WHERE name = 'reader2'), datetime('now'), datetime('now'));",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 65).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    for table in [
        "channel_boundary_event",
        "channel_boundary",
        "channel_delivery",
        "channel_event",
        "channel_member",
    ] {
        assert!(
            !object_exists(&conn, "table", table),
            "{table} should have been dropped"
        );
    }
    assert!(object_exists(&conn, "table", "channel_read"));
    for column in [
        "members",
        "gate",
        "grace_secs",
        "clock",
        "misses_to_gate",
        "lock_max_secs",
        "keep_secs",
    ] {
        assert!(
            !column_exists(&conn, "channel", column),
            "channel.{column} should have been dropped"
        );
    }
    for column in ["key", "title", "created"] {
        assert!(column_exists(&conn, "channel", column));
    }
    assert_eq!(count(&conn, "SELECT count(*) FROM channel_message"), 3);
    assert_eq!(count(&conn, "SELECT count(*) FROM channel"), 4);
    let read = |name: &str, channel: &str| -> Option<i64> {
        conn.query_row(
            "SELECT last_seq FROM channel_read
              WHERE pen_id = (SELECT id FROM pen WHERE name = ?1) AND channel = ?2",
            params![name, channel],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
    };
    assert_eq!(
        read("reader", "general"),
        Some(1),
        "only fetched rows seed the cursor"
    );
    assert_eq!(read("reader", "changes"), None);
    assert_eq!(read("reader2", "general"), Some(2));
    assert_eq!(read("reader2", "changes"), Some(3));
}
