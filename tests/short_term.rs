//! #391 — the short-term memory queue schema: short_term, short_term_discard, and their word indexes.
//! remember() writes here; the consolidator (soma/brain) reads it. No behaviour lives in this schema.

mod common;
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

fn discard_matches(conn: &Connection, term: &str) -> Vec<i64> {
    let mut stmt = conn
        .prepare(
            "SELECT rowid FROM short_term_discard_fts WHERE short_term_discard_fts MATCH ?1 ORDER BY rowid",
        )
        .expect("prepare");
    stmt.query_map([term], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

fn enqueue(conn: &Connection, information: &str) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen) VALUES (?1, 'stet')",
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
        conn.execute(
            "INSERT INTO short_term (information, pen) VALUES ('', 'stet')",
            []
        )
        .is_err()
    );
}

#[test]
fn identity_kind_and_claim_state_are_columns() {
    let conn = store();
    let id = enqueue(&conn, "a fact");
    let (pen, kind): (String, String) = conn
        .query_row(
            "SELECT pen, kind FROM short_term WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("identity");
    assert_eq!(pen, "stet");
    assert_eq!(kind, "remember");

    // kind is a closed set: only remember or forget.
    assert!(
        conn.execute(
            "INSERT INTO short_term (information, pen, kind) VALUES ('x', 'stet', 'note')",
            []
        )
        .is_err()
    );

    // a forget carries its resolved target key; claim state is writable.
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, target_key) VALUES ('forget this', 'stet', 'forget', 'some-key')",
        [],
    )
    .expect("forget item");
    conn.execute(
        "UPDATE short_term SET status = 'grouped', claimed_at = '2026-12-20 06:00:00', claimed_by = 'consolidator' WHERE id = ?1",
        [id],
    )
    .expect("claim");

    // pen is required: an item without an author is refused.
    assert!(
        conn.execute("INSERT INTO short_term (information) VALUES ('no pen')", [])
            .is_err()
    );
}

#[test]
fn a_discarded_item_is_kept_with_its_reason() {
    let conn = store();
    conn.execute(
        "INSERT INTO short_term_discard (information, pen, created, reason) \
         VALUES ('a fact glanced at twice', 'stet', '2026-12-20 05:00:00', 'duplicate of an existing row')",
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

#[test]
fn an_item_found_is_still_findable_after_it_is_discarded() {
    let conn = store();
    let id = enqueue(&conn, "the gateway is a pod, not a VIP; reach it by name");
    assert_eq!(matches(&conn, "gateway"), vec![id]);

    // The discard is a MOVE: delete from the queue, insert into the discard table with a reason.
    let information: String = conn
        .query_row(
            "SELECT information FROM short_term WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("read item");
    conn.execute("DELETE FROM short_term WHERE id = ?1", [id])
        .expect("delete from queue");
    conn.execute(
        "INSERT INTO short_term_discard (information, pen, created, reason) \
         VALUES (?1, 'stet', '2026-12-20 05:00:00', 'not a place on the map')",
        [&information],
    )
    .expect("insert discard");
    let did = conn.last_insert_rowid();

    // Found by the same words that found it in the queue — the discard did not vanish from search.
    assert!(matches(&conn, "gateway").is_empty());
    assert_eq!(discard_matches(&conn, "gateway"), vec![did]);
}

#[test]
fn a_discarded_row_refuses_empty_information() {
    let conn = store();
    assert!(conn
        .execute(
            "INSERT INTO short_term_discard (information, pen, created, reason) VALUES ('', 'stet', '2026-12-20 05:00:00', 'x')",
            [],
        )
        .is_err());
}

#[test]
fn the_queue_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let id = {
        let conn = db::open(&paths).expect("open store");
        let id = enqueue(&conn, "the write door now refuses a page");
        conn.execute(
            "INSERT INTO short_term_discard (information, pen, created, reason) VALUES (?1, 'stet', '2026-12-20 05:00:00', 'dup')",
            ["a fact glanced at twice"],
        )
        .expect("discard");
        id
    };

    let conn = db::open(&paths).expect("reopen store");
    let status: String = conn
        .query_row("SELECT status FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("row survived the reopen");
    assert_eq!(status, "pending");
    assert_eq!(matches(&conn, "refuses"), vec![id]);
    assert_eq!(discard_matches(&conn, "glanced").len(), 1);
}

#[test]
fn a_discard_text_update_reindexes() {
    let conn = store();
    conn.execute(
        "INSERT INTO short_term_discard (information, pen, created, reason) VALUES ('a discarded fact', 'stet', '2026-12-20 05:00:00', 'dup')",
        [],
    )
    .expect("discard");
    let did = conn.last_insert_rowid();
    assert_eq!(discard_matches(&conn, "discarded"), vec![did]);

    conn.execute(
        "UPDATE short_term_discard SET information = 'a corrected discard' WHERE id = ?1",
        [did],
    )
    .expect("update");
    assert!(discard_matches(&conn, "discarded").is_empty());
    assert_eq!(discard_matches(&conn, "corrected"), vec![did]);
}

#[path = "memory_search_short_term.rs"]
mod memory_search_short_term;
#[path = "remember.rs"]
mod remember;
#[path = "reminisce.rs"]
mod reminisce;
#[path = "short_term_report.rs"]
mod short_term_report;
#[path = "short_term_vec.rs"]
mod short_term_vec;
