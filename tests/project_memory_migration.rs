mod common;

use common::{count, temp_store};
use ellmephant::db;
use ellmephant::db::migrate;
use ellmephant::index::vec;
use ellmephant::store::project_memory;
use rusqlite::Connection;

fn legacy_project_tables(conn: &Connection) {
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
        );
        CREATE TABLE IF NOT EXISTS project_link (
            project_key TEXT NOT NULL,
            to_key TEXT NOT NULL,
            to_type TEXT NOT NULL DEFAULT 'memory' CHECK (to_type IN ('memory', 'project')),
            rel TEXT NOT NULL DEFAULT 'see',
            PRIMARY KEY (project_key, to_key, rel)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_project_link_to ON project_link(to_key, to_type);",
    )
    .unwrap();
}

fn downgrade(conn: &Connection) {
    let _ = conn.execute("ALTER TABLE short_term DROP COLUMN affects", []);
    let _ = conn.execute("ALTER TABLE short_term_discard DROP COLUMN affects", []);
    conn.pragma_update(None, "user_version", 75).unwrap();
}

fn insert_memory(conn: &Connection, key: &str, body: &str, tags: &str) {
    conn.execute(
        "INSERT INTO memory (key, title, body, tags, asserted_by, audience, owner)
         VALUES (?1, ?1, ?2, ?3, 'anonymous', 'public',
                 (SELECT id FROM pen WHERE name = 'commons'))",
        rusqlite::params![key, body, tags],
    )
    .unwrap();
}

#[test]
fn projects_migrate_to_tagged_memories_and_their_links_follow() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    legacy_project_tables(&conn);
    insert_memory(
        &conn,
        "m1",
        "member sees [[prj:alpha]] and `[[prj:alpha]]`",
        "prj:alpha,topic",
    );
    conn.execute(
        "INSERT INTO project (key, title, goal, state, status, owner, tags, mem_preload,
                              created, updated, start_date, end_date, asserted_by, last_written_by)
         VALUES ('alpha', 'Alpha', 'ship it', 'line one\nline two [[ghost]]', 'active',
                 'Cline,James', 'team,infra', 'p1,p2',
                 '2026-01-01 00:00:00', '2026-01-02 00:00:00', '2026-01-03', '',
                 'stet', 'cline')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel)
         SELECT id, 'alpha', 'project', 'see' FROM memory WHERE key = 'm1'",
        [],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO project_link (project_key, to_key, to_type, rel)
           VALUES ('alpha', 'p1', 'memory', 'see'), ('alpha', 'ghost', 'memory', 'see');
         INSERT INTO memory_version (type, key, n, encoding, content)
           VALUES ('project', 'alpha', 1, 'json', '{}');
         INSERT INTO history_fts (body, key, n, type) VALUES ('old', 'alpha', 1, 'project');
         INSERT INTO encode_queue (keyslug, content, priority) VALUES ('project:alpha', 'old', 3);",
    )
    .unwrap();
    vec::ensure(&conn, 2).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    vec::upsert(&tx, (1i64 << 40) + 1, "project", "alpha", &[1.0, 0.0]).unwrap();
    tx.commit().unwrap();
    downgrade(&conn);
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0076");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    let row: (String, String, String, String, String, String, String) = conn
        .query_row(
            "SELECT title, body, tags, source, audience, asserted_by, edited_by
               FROM memory WHERE key = 'alpha'",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(row.0, "Alpha");
    assert!(row.1.contains("## Goal\nship it"));
    assert!(row.1.contains("line one\nline two [[ghost]]"));
    assert!(row.1.contains("owner: Cline, James"));
    assert!(!row.1.contains("preload:"));
    assert!(row.2.split(',').any(|t| t == "project"));
    assert!(row.2.split(',').any(|t| t == "status:active"));
    assert!(row.2.split(',').any(|t| t == "team"));
    assert!(row.2.split(',').any(|t| t == "infra"));
    assert!(!row.2.split(',').any(|t| t == "prj:alpha"));
    assert_eq!(row.3, "migration:0076");
    assert_eq!(row.4, "public");
    assert_eq!(row.5, "stet");
    assert_eq!(row.6, "cline");

    let doc = project_memory::parse("alpha", "Alpha", &row.2, &row.1).unwrap();
    assert_eq!(doc.status, "active");
    assert_eq!(doc.goal, "ship it");
    assert_eq!(doc.state, "line one\nline two [[ghost]]");
    assert_eq!(doc.owner, vec!["Cline", "James"]);
    assert_eq!(doc.start_date, "2026-01-03");

    let member: (String, String) = conn
        .query_row("SELECT body, tags FROM memory WHERE key = 'm1'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(member.0, "member sees [[alpha]] and `[[prj:alpha]]`");
    assert!(member.1.split(',').any(|t| t == "prj:alpha"));

    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link WHERE from_id = (SELECT id FROM memory WHERE key = 'm1')
               AND to_key = 'alpha' AND to_type = 'memory'"
        ),
        1,
        "a project link edge becomes a memory edge"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link l JOIN memory m ON m.id = l.from_id
              WHERE m.key = 'alpha' AND l.to_key IN ('p1', 'ghost') AND l.to_type = 'memory'"
        ),
        2,
        "edges authored in project state migrate to the project memory"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_version WHERE type = 'project'"
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM history_fts WHERE type = 'project'"
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM encode_queue WHERE keyslug LIKE 'project:%'"
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM encode_queue WHERE keyslug = 'memory:alpha'"
        ),
        1
    );
    assert_eq!(vec::count_of(&conn, "project").unwrap(), 0);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'project'"
        ),
        0,
        "the project table is dropped by 0077"
    );
    let map = db::meta::get(&conn, "migration.0076.project_keys")
        .unwrap()
        .unwrap_or_default();
    assert!(map.contains("\"alpha\":\"alpha\""));
}

#[test]
fn colliding_project_keys_get_a_deterministic_new_key_and_links_rewrite() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    legacy_project_tables(&conn);
    insert_memory(&conn, "alpha", "the existing memory", "");
    insert_memory(&conn, "alpha-project", "already taken", "");
    insert_memory(&conn, "m", "sees [[prj:alpha]]", "prj:alpha");
    conn.execute(
        "INSERT INTO project (key, title, state, tags) VALUES ('alpha', 'Project Alpha', '[[other]]', 'prj:alpha,process'),
                ('beta', 'Beta', 'x', 'prj:beta-project-2')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel)
         SELECT id, 'alpha', 'project', 'see' FROM memory WHERE key = 'm'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO project_link (project_key, to_key, to_type, rel)
         VALUES ('alpha', 'other', 'memory', 'see'), ('alpha', 'beta', 'project', 'see')",
        [],
    )
    .unwrap();
    downgrade(&conn);
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0076");
    let new_key: String = conn
        .query_row(
            "SELECT key FROM memory WHERE title = 'Project Alpha'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        new_key, "alpha-project-2",
        "collision policy is deterministic and avoids both keys"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory WHERE key = 'alpha' AND body = 'the existing memory'"
        ),
        1,
        "the existing memory is untouched"
    );
    assert_eq!(
        conn.query_row("SELECT body FROM memory WHERE key = 'm'", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "sees [[alpha-project-2]]"
    );
    assert_eq!(
        conn.query_row("SELECT tags FROM memory WHERE key = 'm'", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "prj:alpha-project-2"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link WHERE from_id = (SELECT id FROM memory WHERE key = 'm')
               AND to_key = 'alpha-project-2' AND to_type = 'memory'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM memory_link l JOIN memory m ON m.id = l.from_id
              WHERE m.key = 'alpha-project-2' AND l.to_key IN ('other', 'beta')"
        ),
        2
    );
    let map = db::meta::get(&conn, "migration.0076.project_keys")
        .unwrap()
        .unwrap();
    assert!(map.contains("\"alpha\":\"alpha-project-2\""));
    assert!(map.contains("\"beta\":\"beta\""));
}

#[test]
fn project_reader_lists_open_tagged_memories_only() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    legacy_project_tables(&conn);
    insert_memory(
        &conn,
        "open-one",
        "## Goal\nkeep going\n\n## State\nworking",
        "project,status:active",
    );
    insert_memory(
        &conn,
        "finished",
        "## Goal\ndone\n\n## State\n",
        "project,status:done",
    );
    insert_memory(&conn, "ordinary", "no project tag", "");
    let docs = project_memory::list_open(&conn, &ellmephant::store::audience::Reader::everything())
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].key, "open-one");
    assert_eq!(docs[0].status, "active");
    assert_eq!(docs[0].goal, "keep going");
}

#[test]
fn dangling_project_tokens_are_left_alone_and_recorded() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    legacy_project_tables(&conn);
    insert_memory(&conn, "m", "see [[prj:real]] and [[prj:ghost]]", "");
    conn.execute(
        "INSERT INTO project (key, title, state, tags) VALUES
            ('real', 'Real', 'see [[prj:ghost]]', 'prj:real')",
        [],
    )
    .unwrap();
    downgrade(&conn);
    drop(conn);

    let conn = db::open(&paths).expect("reopen");
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'real'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(body.contains("see [[prj:ghost]]"), "{body}");
    let member: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'm'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(member, "see [[real]] and [[prj:ghost]]");
    let dangling = db::meta::get(&conn, "migration.0076.dangling_project_tokens")
        .unwrap()
        .unwrap();
    assert!(dangling.contains("ghost"), "{dangling}");
    let tags: String = conn
        .query_row("SELECT tags FROM memory WHERE key = 'real'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(!tags.split(',').any(|t| t.starts_with("prj:")));
}

#[test]
fn migration_0080_strips_project_preload_lines_and_keeps_history() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    insert_memory(
        &conn,
        "proj-one",
        "## Goal\nkeep the goal\n\n## State\nstill running\n\n## Fields\nowner: Cline\npreload: dead-key, another-dead",
        "project,status:active",
    );
    insert_memory(
        &conn,
        "not-a-project",
        "preload: keep this line on non-project rows",
        "topic",
    );
    conn.pragma_update(None, "user_version", 79).unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0080");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'proj-one'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(body.contains("## Goal\nkeep the goal"));
    assert!(body.contains("owner: Cline"));
    assert!(!body.contains("preload:"), "{body}");
    let other: String = conn
        .query_row(
            "SELECT body FROM memory WHERE key = 'not-a-project'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(other, "preload: keep this line on non-project rows");
    let versions = count(
        &conn,
        "SELECT count(*) FROM memory_version WHERE key = 'proj-one' AND note LIKE 'migration 0080%'",
    );
    assert_eq!(versions, 1);
    let queued = count(
        &conn,
        "SELECT count(*) FROM encode_queue WHERE keyslug = 'memory:proj-one'",
    );
    assert_eq!(queued, 1);
}
