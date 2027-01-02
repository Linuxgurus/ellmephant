use crate::common;

use common::{count, temp_store};
use ellmephant::db;
use ellmephant::db::migrate;
use ellmephant::index::vec;
use ellmephant::store::{links, project_memory};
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
    let _ = conn.execute("DROP INDEX IF EXISTS idx_link_b", []);
    let _ = conn.execute("DROP TABLE memory_link", []);
    conn.execute_batch(
        "CREATE TABLE memory_link (
           from_id INTEGER NOT NULL REFERENCES memory(id) ON DELETE CASCADE,
           to_key  TEXT    NOT NULL,
           rel     TEXT    NOT NULL DEFAULT 'see',
           to_type TEXT    NOT NULL DEFAULT 'memory',
           PRIMARY KEY (from_id, to_key, rel)
         ) WITHOUT ROWID;
         CREATE INDEX idx_link_to ON memory_link(to_key);",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 75).unwrap();
}

fn insert_memory(conn: &Connection, key: &str, body: &str, tags: &str) {
    conn.execute(
        "INSERT INTO memory (key, title, body, tags, asserted_by)
         VALUES (?1, ?1, ?2, ?3, 'anonymous')",
        rusqlite::params![key, body, tags],
    )
    .unwrap();
}

#[test]
fn projects_migrate_to_tagged_memories_and_their_links_follow() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    downgrade(&conn);
    legacy_project_tables(&conn);
    insert_memory(
        &conn,
        "m1",
        "member sees [[prj:alpha]] and `[[prj:alpha]]`",
        "prj:alpha,topic",
    );
    insert_memory(&conn, "p1", "p1 body", "");
    conn.execute(
        "INSERT INTO project (key, title, goal, state, status, owner, tags, mem_preload,
                              created, updated, start_date, end_date, asserted_by, last_written_by)
         VALUES ('alpha', 'Alpha', 'ship it', 'line one\nline two [[ghost]]\n[[p1]]', 'active',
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
    vec::upsert_chunks(&tx, (1i64 << 40) + 1, "project", "alpha", &[vec![1.0, 0.0]]).unwrap();
    tx.commit().unwrap();
    drop(conn);

    let conn = db::open(&paths).expect("reopen runs 0076");
    assert_eq!(migrate::version(&conn).unwrap(), migrate::latest());
    let row: (String, String, String, String, String, String) = conn
        .query_row(
            "SELECT title, body, tags, source, asserted_by, edited_by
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
                ))
            },
        )
        .unwrap();
    assert_eq!(row.0, "Alpha");
    assert!(row.1.contains("## Goal\nship it"));
    assert!(row.1.contains("line one\nline two [[ghost]]"));
    assert!(!row.1.contains("owner:"));
    assert!(!row.1.contains("preload:"));
    assert!(row.2.split(',').any(|t| t == "project"));
    assert!(row.2.split(',').any(|t| t == "status:active"));
    assert!(row.2.split(',').any(|t| t == "team"));
    assert!(row.2.split(',').any(|t| t == "infra"));
    assert!(!row.2.split(',').any(|t| t == "prj:alpha"));
    assert_eq!(row.3, "migration:0076");
    assert_eq!(row.4, "stet");
    assert_eq!(row.5, "cline");

    let doc = project_memory::parse("alpha", "Alpha", &row.2, &row.1).unwrap();
    assert_eq!(doc.status, "active");
    assert_eq!(doc.goal, "ship it");
    assert_eq!(
        doc.state, "line one\nline two [[ghost]]\n[[p1]]",
        "legacy bodies keep their inert tokens until the row is next updated"
    );
    assert_eq!(doc.start_date, "2026-01-03");

    let member: (String, String) = conn
        .query_row("SELECT body, tags FROM memory WHERE key = 'm1'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(member.0, "member sees [[alpha]] and `[[prj:alpha]]`");
    assert!(member.1.split(',').any(|t| t == "prj:alpha"));

    let m1_links = links::links_of(&conn, "m1").unwrap();
    assert!(
        m1_links
            .iter()
            .any(|l| l.key == "alpha" && l.why.starts_with("legacy [[link]]")),
        "a project link edge becomes a legacy undirected memory edge: {m1_links:?}"
    );
    let alpha_links = links::links_of(&conn, "alpha").unwrap();
    assert!(alpha_links.iter().any(|l| l.key == "p1"), "{alpha_links:?}");
    assert!(
        !alpha_links.iter().any(|l| l.key == "ghost"),
        "unresolved ghost target is dropped by migration 0085: {alpha_links:?}"
    );
    let report = db::meta::get(&conn, "migration.0085.links")
        .unwrap()
        .unwrap();
    assert!(report.contains("ghost"), "{report}");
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
    assert_eq!(vec::chunk_count(&conn).unwrap(), 0);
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
    downgrade(&conn);
    legacy_project_tables(&conn);
    insert_memory(&conn, "alpha", "the existing memory", "");
    insert_memory(&conn, "alpha-project", "already taken", "");
    insert_memory(&conn, "m", "sees [[prj:alpha]]", "prj:alpha");
    insert_memory(&conn, "other", "other memory", "");
    conn.execute(
        "INSERT INTO project (key, title, state, tags) VALUES ('alpha', 'Project Alpha', '[[other]] [[beta]]', 'prj:alpha,process'),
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
    let m_links = links::links_of(&conn, "m").unwrap();
    assert!(m_links.iter().any(|l| l.key == "alpha-project-2"));
    let hub_links = links::links_of(&conn, "alpha-project-2").unwrap();
    for target in ["other", "beta", "m"] {
        assert!(
            hub_links.iter().any(|l| l.key == target),
            "{target}: {hub_links:?}"
        );
    }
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
    let docs = project_memory::list_open(&conn).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].key, "open-one");
    assert_eq!(docs[0].status, "active");
    assert_eq!(docs[0].goal, "keep going");
}

#[test]
fn dangling_project_tokens_are_left_alone_and_recorded() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).unwrap();
    downgrade(&conn);
    legacy_project_tables(&conn);
    insert_memory(&conn, "m", "see [[prj:real]] and [[prj:ghost]]", "");
    conn.execute(
        "INSERT INTO project (key, title, state, tags) VALUES
            ('real', 'Real', 'see [[prj:ghost]]', 'prj:real')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel)
         SELECT id, 'real', 'project', 'see' FROM memory WHERE key = 'm'",
        [],
    )
    .unwrap();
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
