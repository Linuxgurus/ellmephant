use ellmephant::db::migrate;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::{self, Memory};

mod common;
use common::temp_store;

const DIM: usize = 8;

fn seed_pen(conn: &rusqlite::Connection, name: &str, parent: Option<&str>) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
        rusqlite::params![name, parent],
    )
    .expect("seed pen");
}

fn owner(conn: &rusqlite::Connection, key: &str) -> Option<Pen> {
    store::get(conn, key).expect("get").expect("row").owner
}

fn add(conn: &rusqlite::Connection, embedder: &HashEmbedder, key: &str, author: Option<&str>) {
    let mem = Memory {
        key: Key::new(key).unwrap(),
        title: format!("row {key}"),
        body: "the facts".to_string(),
        asserted_by: author.map(|a| Pen::new(a).unwrap()),
        ..Default::default()
    };
    common::add_now(conn, embedder, &mem).expect("add memory");
}

fn rewrite(conn: &rusqlite::Connection, key: &str, author: &str) -> Result<(), String> {
    let patch = store::Patch {
        key: Some(Key::new(key).unwrap()),
        acted_by: Some(Pen::new(author).unwrap()),
        title: Some(format!("rewritten by {author}")),
        body: Some("changed".to_string()),
        asserted_by: Some(Pen::new(author).unwrap()),
        ..Default::default()
    };
    store::merge(conn, &patch)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn migration_classifies_commons_by_release_receipt_and_reports_counts_and_rule() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    conn.execute(
        "DELETE FROM meta WHERE k = 'migration.0065.commons_state'",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM pen WHERE lower(name) = 'commons'", [])
        .unwrap();
    for (key, asserted_by, audience) in [
        ("released", "stet", "public"),
        ("published", "stet", "public"),
        ("ghost", "anonymous", "public"),
        ("named-lost", "stet", "pen:stet"),
        ("reclaimed", "stet", "public"),
    ] {
        conn.execute(
            "INSERT INTO memory (key, title, body, created, updated, asserted_by, audience)
             VALUES (?1, 't', 'b', datetime('now'), datetime('now'), ?2, ?3)",
            rusqlite::params![key, asserted_by, audience],
        )
        .unwrap();
    }
    for (key, action) in [
        ("released", "disclaim"),
        ("published", "publish"),
        ("reclaimed", "disclaim"),
        ("reclaimed", "adopt"),
    ] {
        conn.execute(
            "INSERT INTO pen_event (key, action, pen_id)
             VALUES (?1, ?2, (SELECT id FROM pen WHERE name = 'estate'))",
            rusqlite::params![key, action],
        )
        .unwrap();
    }
    conn.execute(
        "ALTER TABLE config ADD COLUMN granted_by INTEGER REFERENCES pen(id)",
        [],
    )
    .unwrap();
    conn.execute_batch(include_str!("../migrations/0044_config_event.sql"))
        .unwrap();
    conn.execute_batch(
        "ALTER TABLE memory ADD COLUMN recheck_by TEXT;
         ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
         ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;
         CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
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
            recheck_by TEXT,
            CHECK (status IN ('todo', 'active', 'paused', 'done', 'aborted'))
        );",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 64).unwrap();
    drop(conn);

    let conn = ellmephant::db::open(&paths).unwrap();
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    assert_eq!(owner(&conn, "released").as_deref(), Some("commons"));
    assert_eq!(owner(&conn, "published").as_deref(), Some("commons"));
    assert_eq!(owner(&conn, "ghost"), None);
    assert_eq!(owner(&conn, "named-lost"), None);
    assert_eq!(
        owner(&conn, "reclaimed"),
        None,
        "a later adopt supersedes the release receipt"
    );

    let audience = |key: &str| -> String {
        conn.query_row("SELECT audience FROM memory WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(audience("ghost"), "pen:estate");
    assert_eq!(audience("reclaimed"), "pen:estate");
    assert_eq!(audience("named-lost"), "pen:stet");
    assert_eq!(audience("released"), "public");

    let report = ellmephant::db::meta::get(&conn, migrate::COMMONS_REPORT)
        .unwrap()
        .expect("migration wrote its report");
    let report: serde_json::Value = serde_json::from_str(&report).expect("report is JSON");
    assert_eq!(report["rule"], "release-receipt");
    assert!(
        report["rule_detail"]
            .as_str()
            .unwrap()
            .contains("quarantined")
    );
    assert_eq!(report["commons"], 2);
    assert_eq!(report["lost"], 3);
    assert_eq!(report["lost_quarantined"], 2);
}

#[test]
fn a_new_row_without_an_author_is_owned_by_commons_not_null() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "authored-by-nobody", None);

    assert_eq!(
        owner(&conn, "authored-by-nobody").as_deref(),
        Some("commons")
    );
    let nulls = common::count(&conn, "SELECT count(*) FROM memory WHERE owner IS NULL");
    assert_eq!(nulls, 0);
}

#[test]
fn a_lost_owner_row_is_not_writable_until_adopted_and_the_finder_lists_it() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let embedder = HashEmbedder::new(DIM);
    seed_pen(&conn, "stet", Some("estate"));
    seed_pen(&conn, "cline", Some("estate"));
    add(&conn, &embedder, "lost", Some("stet"));
    conn.execute(
        "UPDATE memory SET owner = NULL, audience = 'pen:stet' WHERE key = 'lost'",
        [],
    )
    .unwrap();

    let err = rewrite(&conn, "lost", "stet").unwrap_err();
    assert!(err.contains("lost-owner"), "{err}");
    let rows = store::unowned(&conn, &Reader::pen(&Pen::new("stet").unwrap()), 50).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "lost");
    assert_eq!(rows[0].why, "lost-owner");

    store::adopt(
        &conn,
        &Key::new("lost").unwrap(),
        &Pen::new("stet").unwrap(),
        false,
    )
    .expect("a readable lost row can be adopted");
    assert_eq!(owner(&conn, "lost").as_deref(), Some("stet"));
    rewrite(&conn, "lost", "stet").expect("the owner may write it again");
}

#[test]
fn a_commons_row_is_deliberately_writable_by_every_pen_and_owned_by_commons() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let embedder = HashEmbedder::new(DIM);
    seed_pen(&conn, "stet", Some("estate"));
    seed_pen(&conn, "cline", Some("estate"));
    add(&conn, &embedder, "shared", Some("stet"));
    store::disclaim(
        &conn,
        &Key::new("shared").unwrap(),
        &Pen::new("stet").unwrap(),
        false,
    )
    .expect("disclaim");

    assert_eq!(owner(&conn, "shared").as_deref(), Some("commons"));
    rewrite(&conn, "shared", "cline").expect("every pen writes the commons");
    assert_eq!(owner(&conn, "shared").as_deref(), Some("commons"));

    let stats = store::stats::compute(&conn, &Reader::everything()).unwrap();
    assert_eq!(stats.commons, 1);
    assert_eq!(stats.unattributed, 0);
}

#[test]
fn the_commons_sentinel_is_reserved() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let commons = Pen::new("commons").unwrap();
    let estate = Pen::new("estate").unwrap();

    let err = store::freeze(&conn, &commons, &estate).unwrap_err();
    assert!(err.to_string().contains("commons"), "{err}");
    let err = store::retire(
        &conn,
        &commons,
        &estate,
        store::Rows::Disclaim,
        store::History::Memorialize,
    )
    .unwrap_err();
    assert!(err.to_string().contains("commons"), "{err}");
    let err = store::mint(&conn, &estate, &commons, "self").unwrap_err();
    assert!(err.to_string().contains("reserved"), "{err}");
    let err = store::credential::issue(&conn, &commons, Some(&estate)).unwrap_err();
    assert!(err.to_string().contains("commons"), "{err}");
}
