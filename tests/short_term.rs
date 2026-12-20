//! #391 — the short-term memory queue schema: short_term, short_term_discard, and the word index.
//! remember() writes here; the consolidator (#395) reads it. No behaviour lives in this schema.

use ellmephant::config::Paths;
use ellmephant::db;
use rusqlite::Connection;

fn store() -> Connection {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    std::mem::forget(dir);
    conn
}

fn matches(conn: &Connection, term: &str) -> Vec<i64> {
    let mut stmt = conn
        .prepare("SELECT rowid FROM short_term_fts WHERE short_term_fts MATCH ?1 ORDER BY rowid")
        .expect("prepare");
    stmt.query_map([term], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

fn enqueue(conn: &Connection, information: &str) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information) VALUES (?1)",
        [information],
    )
    .expect("insert");
    conn.last_insert_rowid()
}

#[test]
fn the_queue_tables_exist_and_start_empty() {
    let conn = store();
    for table in ["short_term", "short_term_discard"] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get(0),
            )
            .expect("schema query");
        assert_eq!(n, 1, "{table} must exist");
        let rows: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 0, "{table} starts empty");
    }
}

#[test]
fn an_item_is_searchable_the_moment_it_lands() {
    let conn = store();
    let id = enqueue(&conn, "the gateway is a pod, not a VIP; reach it by name");
    assert_eq!(matches(&conn, "gateway"), vec![id]);
    assert!(matches(&conn, "zanzibar").is_empty());

    conn.execute(
        "UPDATE short_term SET information = ?1 WHERE id = ?2",
        rusqlite::params!["the write door now refuses a page", id],
    )
    .expect("update");
    assert!(matches(&conn, "gateway").is_empty());
    assert_eq!(matches(&conn, "refuses"), vec![id]);

    conn.execute("DELETE FROM short_term WHERE id = ?1", [id])
        .expect("delete");
    assert!(matches(&conn, "refuses").is_empty());
}

#[test]
fn status_is_a_closed_set_and_defaults_to_pending() {
    let conn = store();
    let id = enqueue(&conn, "a fact");
    let status: String = conn
        .query_row("SELECT status FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("status");
    assert_eq!(status, "pending");

    let bad = conn.execute(
        "UPDATE short_term SET status = 'discarded' WHERE id = ?1",
        [id],
    );
    assert!(
        bad.is_err(),
        "a discard is a MOVE to short_term_discard, not a status on this table"
    );
}

#[test]
fn an_empty_information_row_is_refused() {
    let conn = store();
    assert!(
        conn.execute("INSERT INTO short_term (information) VALUES ('')", [])
            .is_err()
    );
}

#[test]
fn a_discarded_item_is_kept_with_its_reason() {
    let conn = store();
    conn.execute(
        "INSERT INTO short_term_discard (information, created, reason) \
         VALUES ('a fact glanced at twice', '2026-12-20 05:00:00', 'duplicate of an existing row')",
        [],
    )
    .expect("insert discard");
    let (info, reason): (String, String) = conn
        .query_row(
            "SELECT information, reason FROM short_term_discard",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read discard");
    assert_eq!(info, "a fact glanced at twice");
    assert_eq!(reason, "duplicate of an existing row");
}
