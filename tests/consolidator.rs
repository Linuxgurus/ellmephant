//! #395 — store-side consolidator verbs: claim / neighbours / receipt / list.

mod common;

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::consolidator::{self, CLAIM_HOLD_SECS, ReceiptInput};
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    seed_pens(&conn);
    (dir, conn)
}

fn seed_pens(conn: &Connection) {
    let sql = "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('cline', 'self', (SELECT id FROM pen WHERE name = 'james'));";
    conn.execute_batch(sql).expect("seed pens");
}

fn pen(name: &str) -> Pen {
    Pen::new(name).expect("pen")
}

fn enqueue(conn: &Connection, information: &str, author: &str, _audience: Option<&str>) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, status)
         VALUES (?1, ?2, 'remember', 'pending')",
        rusqlite::params![information, author],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

fn discard_matches(conn: &Connection, term: &str) -> Vec<i64> {
    let mut stmt = conn
        .prepare(
            "SELECT rowid FROM short_term_discard_fts
              WHERE short_term_discard_fts MATCH ?1 ORDER BY rowid",
        )
        .expect("prepare");
    stmt.query_map([term], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

fn queue_matches(conn: &Connection, term: &str) -> Vec<i64> {
    let mut stmt = conn
        .prepare("SELECT rowid FROM short_term_fts WHERE short_term_fts MATCH ?1 ORDER BY rowid")
        .expect("prepare");
    stmt.query_map([term], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

fn add_memory(
    conn: &Connection,
    embedder: &HashEmbedder,
    key: &str,
    title: &str,
    body: &str,
    _audience: &str,
) {
    store::add(
        conn,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            asserted_by: Some(pen("stet")),
            subject_key: Some(key.to_string()),
            ..Default::default()
        },
    )
    .expect("add memory");
    common::settle(conn, embedder);
}

#[test]
fn claim_is_oldest_first_and_stamps_the_claim() {
    let (_dir, conn) = store();
    let first = enqueue(&conn, "first fact", "stet", None);
    let second = enqueue(&conn, "second fact", "stet", None);

    let claimed = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("one item");
    assert_eq!(claimed.id, first);
    assert_eq!(claimed.status, "grouped");
    assert_eq!(claimed.claimed_by.as_deref(), Some("stet"));
    assert!(claimed.claimed_at.is_some());

    let next = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("second item");
    assert_eq!(next.id, second, "oldest eligible first, and no re-claim");
    assert!(
        consolidator::claim(&conn, &pen("stet"))
            .expect("claim")
            .is_none()
    );
}

#[test]
fn two_claimers_never_get_the_same_row() {
    let (_dir, conn) = store();
    let first = enqueue(&conn, "public fact one", "stet", Some("public"));
    let second = enqueue(&conn, "public fact two", "stet", Some("public"));

    let a = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("item");
    let b = consolidator::claim(&conn, &pen("james"))
        .expect("claim")
        .expect("item");
    assert_eq!(a.id, first);
    assert_eq!(b.id, second);
    assert_ne!(a.id, b.id);
    assert_eq!(b.claimed_by.as_deref(), Some("james"));
    assert!(
        consolidator::claim(&conn, &pen("cline"))
            .expect("claim")
            .is_none()
    );
}

#[test]
fn expired_items_are_moved_to_discard_with_reason_expired_and_stay_findable() {
    let (_dir, conn) = store();
    let expired = enqueue(&conn, "expired zanzibar gateway note", "stet", None);
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired],
    )
    .expect("expire");
    let fresh = enqueue(&conn, "fresh zanzibar note", "stet", None);

    let claimed = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("fresh item");
    assert_eq!(claimed.id, fresh, "expired item is not returned");

    let gone: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term WHERE id = ?1",
            [expired],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(gone, 0, "expired item left short_term");

    let (info, reason, discard_id): (String, String, i64) = conn
        .query_row(
            "SELECT information, reason, id FROM short_term_discard WHERE information LIKE '%expired zanzibar%'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("discard row");
    assert_eq!(info, "expired zanzibar gateway note");
    assert_eq!(reason, "expired");
    assert!(
        queue_matches(&conn, "expired").is_empty(),
        "queue FTS dropped the moved row"
    );
    assert!(
        discard_matches(&conn, "gateway").contains(&discard_id),
        "discard FTS finds the moved item by its words"
    );
}

#[test]
fn a_stale_grouped_claim_returns_to_pending_and_can_be_reclaimed() {
    let (_dir, conn) = store();
    let id = enqueue(&conn, "crashed claim note", "stet", None);
    let claimed = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("item");
    assert_eq!(claimed.id, id);
    conn.execute(
        "UPDATE short_term SET claimed_at = datetime('now', ?1) WHERE id = ?2",
        rusqlite::params![format!("-{} seconds", CLAIM_HOLD_SECS + 60), id],
    )
    .expect("age claim");
    let now = ellmephant::store::clock::now(&conn).expect("now");
    assert_eq!(
        consolidator::recover_stale(&conn, &now).expect("recover"),
        1
    );
    let (status, claimed_at, claimed_by): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT status, claimed_at, claimed_by FROM short_term WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!(status, "pending");
    assert!(claimed_at.is_none());
    assert!(claimed_by.is_none());
    let again = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("reclaimed");
    assert_eq!(again.id, id);
    assert_eq!(again.status, "grouped");
}

#[test]
fn neighbours_return_long_term_rows_without_bumping_usage_or_audit() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "gateway-public",
        "Gateway is a pod",
        "the gateway is a pod not a vip reach it by name",
        "public",
    );
    add_memory(
        &conn,
        &embedder,
        "stet-private-neighbour",
        "Stet gateway note",
        "private gateway routing note for stet",
        "pen:stet",
    );
    add_memory(
        &conn,
        &embedder,
        "james-private-neighbour",
        "James gateway note",
        "private gateway routing note for james",
        "pen:james",
    );
    let id = enqueue(&conn, "the gateway is a pod, not a VIP", "stet", None);

    let out = consolidator::neighbours(&conn, Some(&embedder), id, 8, None).expect("neighbours");
    let keys: Vec<&str> = out.neighbours.iter().map(|n| n.key.as_str()).collect();
    assert!(keys.contains(&"gateway-public"), "{keys:?}");
    assert!(
        out.neighbours
            .iter()
            .all(|n| !n.snippet.is_empty() && !n.via.is_empty()),
        "neighbours carry snippet and via"
    );

    let visits: i64 = conn
        .query_row("SELECT COALESCE(SUM(visits), 0) FROM memory", [], |r| {
            r.get(0)
        })
        .expect("visits");
    assert_eq!(visits, 0, "neighbours is advisory: no visit bump");
}

#[test]
fn receipt_create_and_rewrite_file_the_item_against_a_readable_memory() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "new-fact",
        "New fact",
        "the gateway is a pod",
        "public",
    );
    let id = enqueue(&conn, "the gateway is a pod", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let out = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("new-fact"),
            reason: None,
            receipt: Some("filed as new-fact"),
        },
    )
    .expect("receipt");
    assert_eq!(out.status, "filed");
    assert_eq!(out.filed_key.as_deref(), Some("new-fact"));
    let (status, filed_key, receipt, resolved): (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = conn
        .query_row(
            "SELECT status, filed_key, receipt, resolved_at FROM short_term WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("row");
    assert_eq!(status, "filed");
    assert_eq!(filed_key.as_deref(), Some("new-fact"));
    assert_eq!(receipt.as_deref(), Some("filed as new-fact"));
    assert!(resolved.is_some());

    // Already-filed receipt is refused, not silently rewritten.
    let again = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "rewrite",
            filed_key: Some("new-fact"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("already filed refused");
    assert!(again.to_string().contains("already filed"), "{again}");

    // Missing or non-existent filed_key is refused.
    let id2 = enqueue(&conn, "second fact", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let missing = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id: id2,
            outcome: "create",
            filed_key: None,
            reason: None,
            receipt: None,
        },
    )
    .expect_err("missing filed_key refused");
    assert!(missing.to_string().contains("filed_key"), "{missing}");
    let ghost = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id: id2,
            outcome: "rewrite",
            filed_key: Some("does-not-exist"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("ghost filed_key refused");
    assert!(ghost.to_string().contains("filed_key"), "{ghost}");

    add_memory(
        &conn,
        &embedder,
        "james-only",
        "James only",
        "another row",
        "pen:james",
    );
    let filed = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id: id2,
            outcome: "create",
            filed_key: Some("james-only"),
            reason: None,
            receipt: None,
        },
    )
    .expect("filed_key resolves");
    assert_eq!(filed.status, "filed");
}

#[test]
fn receipt_writes_the_filed_rows_subject_id_onto_every_queue_row() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(&conn, &embedder, "jane-row", "Jane", "jane facts", "public");
    let filed_subject_id: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'jane-row'",
            [],
            |r| r.get(0),
        )
        .expect("subject_id");
    assert!(filed_subject_id.is_some(), "row has a subject");
    let first = enqueue(&conn, "jane fact one", "stet", None);
    let second = enqueue(&conn, "jane fact two", "stet", None);
    // Claim both items, then file both against the same subject-bearing row.
    consolidator::claim(&conn, &pen("stet")).expect("claim one");
    consolidator::claim(&conn, &pen("stet")).expect("claim two");
    for id in [first, second] {
        consolidator::receipt(
            &conn,
            &pen("stet"),
            &ReceiptInput {
                id,
                outcome: "create",
                filed_key: Some("jane-row"),
                reason: None,
                receipt: Some("filed into jane-row"),
            },
        )
        .expect("receipt");
    }
    let stored: Vec<Option<i64>> = {
        let mut stmt = conn
            .prepare("SELECT subject_id FROM short_term WHERE id IN (?1, ?2) ORDER BY id")
            .unwrap();
        stmt.query_map(rusqlite::params![first, second], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(stored, vec![filed_subject_id, filed_subject_id]);
}

#[test]
fn receipt_keeps_a_learn_time_subject_id_instead_of_overwriting_it() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(&conn, &embedder, "jane-row", "Jane", "jane", "public");
    add_memory(&conn, &embedder, "other-row", "Other", "other", "public");
    conn.execute("INSERT INTO subject (key) VALUES ('jane-doe')", [])
        .unwrap();
    let jane_id: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'jane-doe'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let other_id: i64 = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'other-row'",
            [],
            |r| r.get::<_, Option<i64>>(0),
        )
        .unwrap()
        .expect("other-row has a subject");
    assert_ne!(jane_id, other_id);
    let id = enqueue(&conn, "jane fact filed elsewhere", "stet", None);
    conn.execute(
        "UPDATE short_term SET subject_key = 'jane-doe', subject_id = ?1 WHERE id = ?2",
        rusqlite::params![jane_id, id],
    )
    .unwrap();
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("other-row"),
            reason: None,
            receipt: Some("misfiled into another subject"),
        },
    )
    .expect("receipt");
    let stored: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        stored,
        Some(jane_id),
        "learn-time subject survives the receipt (COALESCE), so exact-hit rate is not inflated"
    );
}

#[test]
fn receipt_requires_a_live_claim_by_the_holder_or_an_ancestor() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "filed-note",
        "Filed",
        "row target",
        "public",
    );

    let id = enqueue(&conn, "unclaimed", "stet", None);
    let err = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("filed-note"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("unclaimed refused");
    assert!(err.to_string().contains("not claimed"), "{err}");

    // A sibling cannot even see `stet`'s private item: the reply is the uniform not-found,
    // the same sentence a missing id gets, so an id probe learns nothing.
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let wrong = consolidator::receipt(
        &conn,
        &pen("cline"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("filed-note"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("sibling refused");
    assert!(wrong.to_string().contains("claimed by"), "{wrong}");

    // Stale claim (past the hold) is refused.
    conn.execute(
        "UPDATE short_term SET claimed_at = datetime('now', ?1) WHERE id = ?2",
        rusqlite::params![format!("-{} seconds", CLAIM_HOLD_SECS + 60), id],
    )
    .expect("age claim");
    let stale = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("filed-note"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("stale refused");
    assert!(stale.to_string().contains("stale"), "{stale}");

    // Reset to a fresh claim: james (an ancestor of stet) may receipt it.
    conn.execute(
        "UPDATE short_term SET claimed_at = datetime('now') WHERE id = ?1",
        [id],
    )
    .expect("refresh claim");
    let out = consolidator::receipt(
        &conn,
        &pen("james"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("filed-note"),
            reason: None,
            receipt: None,
        },
    )
    .expect("ancestor receipt");
    assert_eq!(out.status, "filed");
}

#[test]
fn receipt_discard_moves_the_row_and_keeps_it_searchable() {
    let (_dir, conn) = store();
    let id = enqueue(&conn, "ephemeral quokka note", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let missing_reason = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "discard",
            filed_key: None,
            reason: None,
            receipt: None,
        },
    )
    .expect_err("reason required");
    assert!(
        missing_reason.to_string().contains("reason"),
        "{missing_reason}"
    );

    let out = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "discard",
            filed_key: None,
            reason: Some("not a place on the map"),
            receipt: Some("dropped after review"),
        },
    )
    .expect("discard");
    assert_eq!(out.status, "discarded");
    let discard_id = out.discard_id.expect("discard id");

    let left: i64 = conn
        .query_row("SELECT count(*) FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(left, 0, "discarded item left short_term");
    assert!(queue_matches(&conn, "quokka").is_empty());
    let (info, reason, receipt, group_id): (String, String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT information, reason, receipt, group_id FROM short_term_discard WHERE id = ?1",
            [discard_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("discard row");
    assert_eq!(info, "ephemeral quokka note");
    assert_eq!(reason, "not a place on the map");
    assert_eq!(receipt.as_deref(), Some("dropped after review"));
    assert!(group_id.is_none());
    assert!(
        discard_matches(&conn, "quokka").contains(&discard_id),
        "discard FTS finds the words after the move"
    );
}

#[test]
fn list_filters_status_limit_and_omits_expired_rows() {
    let (_dir, conn) = store();
    let pending_a = enqueue(&conn, "pending a", "stet", None);
    let pending_b = enqueue(&conn, "pending b", "stet", None);
    let grouped = enqueue(&conn, "grouped c", "stet", None);
    let expired = enqueue(&conn, "expired d", "stet", None);
    conn.execute(
        "UPDATE short_term SET status = 'grouped', claimed_at = datetime('now'), claimed_by = 'stet' WHERE id = ?1",
        [grouped],
    )
    .expect("group");
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired],
    )
    .expect("expire");

    let pending = consolidator::list(&conn, None, 50).expect("list pending");
    let ids: Vec<i64> = pending.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![pending_a, pending_b]);
    assert!(pending.iter().all(|i| i.age_s >= 0));
    assert!(pending.iter().all(|i| i.status == "pending"));

    let limited = consolidator::list(&conn, Some("pending"), 1).expect("limit");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].id, pending_a);

    let grouped_rows = consolidator::list(&conn, Some("grouped"), 50).expect("grouped");
    assert_eq!(grouped_rows.len(), 1);
    assert_eq!(grouped_rows[0].id, grouped);

    let bad = consolidator::list(&conn, Some("discarded"), 50).expect_err("unknown status refused");
    assert!(bad.to_string().contains("status"), "{bad}");
}

#[test]
fn a_deleted_memory_key_is_not_a_valid_filed_key() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "gone-note",
        "Gone",
        "the row will be deleted",
        "public",
    );
    let id = enqueue(&conn, "fact about a row that will be deleted", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let key = Key::new("gone-note").expect("key");
    store::delete(&conn, &key, Some(&pen("stet"))).expect("delete");
    let err = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("gone-note"),
            reason: None,
            receipt: None,
        },
    )
    .expect_err("deleted filed_key refused");
    assert!(err.to_string().contains("filed_key"), "{err}");
    assert!(
        err.to_string().contains("live memory row"),
        "the refusal says the row must be LIVE, not a version snapshot: {err}"
    );
    let status: String = conn
        .query_row("SELECT status FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("row");
    assert_eq!(status, "grouped", "the item stays claimed, not filed");
}

#[test]
fn receipt_on_an_item_expired_after_the_claim_moves_it_to_discard_as_expired() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "filed-note",
        "Filed",
        "row target",
        "public",
    );
    let id = enqueue(&conn, "expiring after claim", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 minute') WHERE id = ?1",
        [id],
    )
    .expect("expire after claim");
    let out = consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("filed-note"),
            reason: None,
            receipt: Some("filed late"),
        },
    )
    .expect("expired receipt");
    assert_eq!(out.status, "discarded");
    assert_eq!(out.reason.as_deref(), Some("expired"));
    let discard_id = out.discard_id.expect("discard id");
    let left: i64 = conn
        .query_row("SELECT count(*) FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(left, 0, "an expired item never becomes filed");
    let reason: String = conn
        .query_row(
            "SELECT reason FROM short_term_discard WHERE id = ?1",
            [discard_id],
            |r| r.get(0),
        )
        .expect("discard row");
    assert_eq!(reason, "expired");
    assert!(discard_matches(&conn, "expiring").contains(&discard_id));
    assert!(queue_matches(&conn, "expiring").is_empty());
}

#[test]
fn neighbours_surface_affects_hints_even_when_search_misses_them() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "hint-public",
        "Unrelated public row",
        "bananas and pineapples in a bowl",
        "public",
    );
    add_memory(
        &conn,
        &embedder,
        "hint-private",
        "Unrelated private row",
        "secret bananas for james",
        "pen:james",
    );
    let id = enqueue(&conn, "quantum zebra", "stet", None);
    conn.execute(
        "UPDATE short_term SET affects = ?1 WHERE id = ?2",
        rusqlite::params![r#"["hint-public","hint-private","missing-key"]"#, id],
    )
    .expect("set affects");

    let out = consolidator::neighbours(&conn, Some(&embedder), id, 1, None).expect("neighbours");
    let hinted: Vec<&str> = out
        .neighbours
        .iter()
        .filter(|n| n.via == "affects")
        .map(|n| n.key.as_str())
        .collect();
    assert!(hinted.contains(&"hint-public"), "{hinted:?}");
    assert!(hinted.contains(&"hint-private"), "{hinted:?}");
    assert_eq!(
        out.item.affects,
        vec!["hint-public", "hint-private", "missing-key"]
    );
}

#[test]
fn neighbours_rejects_an_expired_item() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    add_memory(
        &conn,
        &embedder,
        "gateway-public",
        "Gateway is a pod",
        "the gateway is a pod not a vip",
        "public",
    );
    let id = enqueue(&conn, "the gateway is a pod", "stet", None);
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 minute') WHERE id = ?1",
        [id],
    )
    .expect("expire");
    let err = consolidator::neighbours(&conn, Some(&embedder), id, 8, None)
        .expect_err("expired item must not resolve");
    assert!(err.to_string().contains("expired"), "{err}");
}

#[test]
fn receipt_discard_by_a_wrong_pen_is_refused() {
    let (_dir, conn) = store();
    let id = enqueue(&conn, "public discard quail note", "stet", Some("public"));
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    let err = consolidator::receipt(
        &conn,
        &pen("cline"),
        &ReceiptInput {
            id,
            outcome: "discard",
            filed_key: None,
            reason: Some("sibling should not drop this"),
            receipt: None,
        },
    )
    .expect_err("wrong pen cannot discard");
    assert!(err.to_string().contains("claimed by"), "{err}");
    let status: String = conn
        .query_row("SELECT status FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("status");
    assert_eq!(status, "grouped", "the claimed item was not discarded");
    let discarded: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term_discard WHERE information LIKE '%quail%'",
            [],
            |r| r.get(0),
        )
        .expect("discard count");
    assert_eq!(discarded, 0);
}

#[test]
fn claim_drives_stale_and_expired_sweeps() {
    let (_dir, conn) = store();
    let expired = enqueue(&conn, "expired grouped tapir note", "stet", None);
    let first = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("item");
    assert_eq!(first.id, expired);
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired],
    )
    .expect("expire claimed item");

    let stale = enqueue(&conn, "stale grouped tapir note", "stet", None);
    let second = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("next item");
    assert_eq!(second.id, stale, "expired claim swept before claiming");
    conn.execute(
        "UPDATE short_term SET claimed_at = datetime('now', ?1) WHERE id = ?2",
        rusqlite::params![format!("-{} seconds", CLAIM_HOLD_SECS + 60), stale],
    )
    .expect("age claim");
    let aged: String = conn
        .query_row(
            "SELECT claimed_at FROM short_term WHERE id = ?1",
            [stale],
            |r| r.get(0),
        )
        .expect("aged claim");
    let fresh = enqueue(&conn, "fresh tapir note", "stet", None);

    let recovered = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("recovered item");
    assert_eq!(
        recovered.id, stale,
        "stale claim is recovered then reclaimed"
    );
    assert_eq!(recovered.status, "grouped");
    assert_ne!(recovered.claimed_at.as_deref(), Some(aged.as_str()));
    let claimed = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("fresh item");
    assert_eq!(claimed.id, fresh);

    let gone: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term WHERE id = ?1",
            [expired],
            |r| r.get(0),
        )
        .expect("expired count");
    assert_eq!(gone, 0);
    let reason: String = conn
        .query_row(
            "SELECT reason FROM short_term_discard WHERE information LIKE '%expired grouped tapir%'",
            [],
            |r| r.get(0),
        )
        .expect("expired discard");
    assert_eq!(reason, "expired");
}

#[test]
fn forget_rows_are_excluded_from_claim_and_recovery() {
    let (_dir, conn) = store();
    let forget_pending = {
        conn.execute(
            "INSERT INTO short_term (information, pen, kind, target_key, status)
             VALUES ('forget pending row', 'stet', 'forget', 'some-key', 'pending')",
            [],
        )
        .expect("forget pending");
        conn.last_insert_rowid()
    };
    let forget_stale = {
        conn.execute(
            "INSERT INTO short_term
                (information, pen, kind, target_key, status, claimed_at, claimed_by)
             VALUES ('forget stale grouped row', 'stet', 'forget', 'some-key', 'grouped',
                     datetime('now', '-2 hours'), 'stet')",
            [],
        )
        .expect("forget stale");
        conn.last_insert_rowid()
    };
    let remember = enqueue(&conn, "remember row after forget", "stet", None);
    let claimed = consolidator::claim(&conn, &pen("stet"))
        .expect("claim")
        .expect("only remember is eligible");
    assert_eq!(claimed.id, remember, "older forget row is skipped");
    assert!(
        consolidator::claim(&conn, &pen("stet"))
            .expect("claim")
            .is_none()
    );

    let now = ellmephant::store::clock::now(&conn).expect("now");
    assert_eq!(
        consolidator::recover_stale(&conn, &now).expect("recover"),
        0,
        "recover_stale ignores forget rows"
    );
    let (status, claimed_by): (String, Option<String>) = conn
        .query_row(
            "SELECT status, claimed_by FROM short_term WHERE id = ?1",
            [forget_stale],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("forget stale row");
    assert_eq!(status, "grouped");
    assert_eq!(claimed_by.as_deref(), Some("stet"));
    let pending_status: String = conn
        .query_row(
            "SELECT status FROM short_term WHERE id = ?1",
            [forget_pending],
            |r| r.get(0),
        )
        .expect("forget pending row");
    assert_eq!(pending_status, "pending");
}

mod http_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use ellmephant::config::Config;
    use ellmephant::http::{HttpState, LockWatch};
    use ellmephant::mcp::{MemoryServer, http_router};
    use ellmephant::model::Spec;
    use ellmephant::store::session::Session;
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use tower::ServiceExt as _;

    fn session(paths: &Paths) -> Session {
        paths.ensure().expect("store root");
        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        cfg.validate().expect("valid config");
        let spec = Spec::from_config(&cfg, paths);
        Session::open(paths.clone(), cfg, spec)
            .expect("open session")
            .with_embedder(Box::new(HashEmbedder::new(64)))
    }

    #[tokio::test]
    async fn mcp_door_round_trips_claim_neighbours_receipt_list() {
        let (_dir, conn) = store();
        add_memory(
            &conn,
            &HashEmbedder::new(64),
            "target-note",
            "Target note",
            "the target body",
            "public",
        );
        let id = enqueue(&conn, "mcp door note", "stet", Some("public"));
        let paths = Paths::from_root(conn_path(&conn));
        drop(conn);
        let s = session(&paths);
        let server = MemoryServer::new(s).with_identity("stet");

        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let handle = tokio::spawn(async move {
            server
                .serve(server_io)
                .await
                .expect("serve")
                .waiting()
                .await
                .expect("wait");
        });
        let client = ().serve(client_io).await.expect("client handshake");
        let call = |name: &'static str, args: serde_json::Value| {
            let client = client.clone();
            async move {
                let result = client
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(args.as_object().expect("object").clone()),
                    )
                    .await
                    .expect("tool call");
                (
                    result.is_error.unwrap_or(false),
                    result
                        .content
                        .iter()
                        .find_map(|c| c.as_text())
                        .map(|t| t.text.clone())
                        .unwrap_or_default(),
                )
            }
        };

        let (err, body) = call("short_term_list", serde_json::json!({})).await;
        assert!(!err, "{body}");
        assert!(body.contains(&id.to_string()), "{body}");

        let (err, body) = call("short_term_claim", serde_json::json!({})).await;
        assert!(!err, "{body}");
        let claimed: serde_json::Value = serde_json::from_str(&body).expect("claim json");
        assert_eq!(claimed["item"]["id"], serde_json::json!(id));
        assert_eq!(claimed["item"]["status"], serde_json::json!("grouped"));
        assert_eq!(claimed["item"]["claimed_by"], serde_json::json!("stet"));

        let (err, body) = call("short_term_neighbours", serde_json::json!({ "id": id })).await;
        assert!(!err, "{body}");
        assert!(body.contains("neighbours"), "{body}");

        let (err, body) = call(
            "short_term_receipt",
            serde_json::json!({
                "id": id,
                "outcome": "create",
                "filed_key": "target-note",
                "receipt": "mcp filed"
            }),
        )
        .await;
        assert!(!err, "{body}");
        assert!(body.contains("\"status\":\"filed\""), "{body}");

        let (err, body) = call("short_term_list", serde_json::json!({ "status": "filed" })).await;
        assert!(!err, "{body}");
        assert!(body.contains("target-note"), "{body}");
        handle.abort();
    }

    fn conn_path(conn: &Connection) -> std::path::PathBuf {
        let path: String = conn
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
                |r| r.get(0),
            )
            .expect("db file");
        std::path::Path::new(&path)
            .parent()
            .expect("db dir")
            .to_path_buf()
    }

    async fn http_call(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = match body {
            Some(b) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn http_door_round_trips_claim_neighbours_receipt_list() {
        let (_dir, conn) = store();
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by)
             SELECT id, ?2, NULL FROM pen WHERE name = ?1",
            rusqlite::params!["stet", ellmephant::store::credential::digest("secret")],
        )
        .expect("credential");
        add_memory(
            &conn,
            &HashEmbedder::new(64),
            "target-note",
            "Target note",
            "the target body",
            "public",
        );
        let id = enqueue(&conn, "http door note", "stet", Some("public"));
        let paths = Paths::from_root(conn_path(&conn));
        drop(conn);
        let s = session(&paths);
        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        let watch = Arc::new(LockWatch::new());
        let state = HttpState::new(paths, cfg, Arc::clone(&watch), Instant::now());
        let server = MemoryServer::with_watch(Arc::new(Mutex::new(s)), watch);
        let app = http_router(server, "127.0.0.1", state);

        let (status, body) = http_call(&app, "GET", "/short-term?format=json", None, &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(&id.to_string()), "{body}");

        let auth = [("X-Stet-From", "stet"), ("X-Stet-Auth", "secret")];
        let (status, body) =
            http_call(&app, "POST", "/short-term/claim?format=json", None, &auth).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let claimed: serde_json::Value = serde_json::from_str(&body).expect("claim json");
        assert_eq!(claimed["item"]["id"], serde_json::json!(id));

        let (status, body) = http_call(
            &app,
            "GET",
            &format!("/short-term/neighbours?id={id}&format=json"),
            None,
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("neighbours"), "{body}");

        let (status, body) = http_call(
            &app,
            "POST",
            "/short-term/receipt?format=json",
            Some(
                &serde_json::json!({
                    "id": id,
                    "outcome": "create",
                    "filed_key": "target-note",
                    "receipt": "http filed"
                })
                .to_string(),
            ),
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("\"status\":\"filed\""), "{body}");

        let (status, body) = http_call(
            &app,
            "GET",
            "/short-term?status=filed&format=json",
            None,
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("target-note"), "{body}");
    }
}

#[test]
fn receipt_from_a_filed_row_with_null_subject_leaves_short_term_subject_null() {
    let (_dir, conn) = store();
    store::add(
        &conn,
        &Memory {
            key: Key::new("legacy-row").expect("key"),
            title: "Legacy".into(),
            body: "legacy facts".into(),
            asserted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .expect("add legacy row");
    let id = enqueue(&conn, "legacy fact", "stet", None);
    consolidator::claim(&conn, &pen("stet")).expect("claim");
    consolidator::receipt(
        &conn,
        &pen("stet"),
        &ReceiptInput {
            id,
            outcome: "create",
            filed_key: Some("legacy-row"),
            reason: None,
            receipt: Some("filed"),
        },
    )
    .expect("receipt");
    let memory_subject: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'legacy-row'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let queue_subject: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(memory_subject, None);
    assert_eq!(queue_subject, None);
    assert_eq!(subjects, 0);
}
