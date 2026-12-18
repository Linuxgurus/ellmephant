//! #254 — `memory_triage`: an append-only READ verdict keyed on both texts' hashes.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Pen;
use ellmephant::store::audience::Reader;
use ellmephant::store::triage;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

const DIM: usize = 64;

fn seed(conn: &Connection, key: &str, body: &str, audience: &str) {
    let mem = Memory {
        key: key.to_string(),
        title: key.to_string(),
        body: body.to_string(),
        audience: audience.to_string(),
        asserted_by: audience.strip_prefix("pen:").map(str::to_string),
        owner: audience.strip_prefix("pen:").map(str::to_string),
        ..Default::default()
    };
    let embedder = HashEmbedder::new(DIM);
    common::add_now(conn, &embedder, &mem).expect("add memory");
}

fn open() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn judge(conn: &Connection, keys: &[&str], verdict: &str, note: Option<&str>) -> triage::Verdict {
    let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    triage::record(
        conn,
        &Reader::everything(),
        &Pen::new("tester").expect("pen"),
        &keys,
        verdict,
        note,
    )
    .expect("record verdict")
}

#[test]
fn a_verdict_is_an_append_only_occurrence_keyed_on_both_hashes() {
    let (_dir, conn) = open();
    seed(&conn, "alpha", "first text", "");
    seed(&conn, "beta", "second text", "");

    let first = judge(&conn, &["alpha", "beta"], "leave", Some("deliberate split"));
    assert_eq!(first.keys, ["alpha", "beta"]);
    assert_eq!(first.asserted_by, "tester", "the proven pen is stamped");
    assert_eq!(first.verdict, "leave");
    assert_eq!(
        first.hashes,
        [
            triage::content_hash(&store::get(&conn, "alpha").unwrap().unwrap()),
            triage::content_hash(&store::get(&conn, "beta").unwrap().unwrap()),
        ]
    );

    // A re-read is a NEW occurrence row, not an in-place edit.
    let second = judge(&conn, &["alpha", "beta"], "merge", None);
    assert!(second.id > first.id);
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_triage", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2, "append-only: the first occurrence remains");

    let list = triage::list(&conn, &Reader::everything(), None, 50).unwrap();
    assert_eq!(list.total, 1, "one standing verdict per pair");
    assert_eq!(list.rows[0].verdict, "merge", "the latest occurrence wins");
    assert_eq!(list.rows[0].id, second.id);
}

#[test]
fn pair_order_is_normalized_so_reversed_order_is_the_same_pair() {
    let (_dir, conn) = open();
    seed(&conn, "alpha", "first text", "");
    seed(&conn, "beta", "second text", "");

    let first = judge(&conn, &["beta", "alpha"], "leave", None);
    let second = judge(&conn, &["alpha", "beta"], "split", None);
    assert_eq!(first.keys, ["alpha", "beta"]);
    assert_eq!(second.keys, ["alpha", "beta"]);
    let stored: Vec<(String, String)> = conn
        .prepare("SELECT key_a, key_b FROM memory_triage ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        stored,
        vec![
            ("alpha".to_string(), "beta".to_string()),
            ("alpha".to_string(), "beta".to_string())
        ]
    );
    let list = triage::list(&conn, &Reader::everything(), None, 50).unwrap();
    assert_eq!(list.total, 1, "(a,b) and (b,a) are one pair");
    assert_eq!(list.rows[0].verdict, "split");
}

#[test]
fn editing_either_memory_invalidates_the_verdict_by_hash() {
    let (_dir, conn) = open();
    seed(&conn, "alpha", "first text", "");
    seed(&conn, "beta", "second text", "");
    judge(&conn, &["alpha", "beta"], "leave", None);

    let fresh = triage::list(&conn, &Reader::everything(), Some(false), 50).unwrap();
    assert_eq!((fresh.total, fresh.rows[0].stale), (1, false));
    assert_eq!(
        triage::list(&conn, &Reader::everything(), Some(true), 50)
            .unwrap()
            .total,
        0
    );

    conn.execute(
        "UPDATE memory SET body = 'rewritten text' WHERE key = 'beta'",
        [],
    )
    .unwrap();
    let stale = triage::list(&conn, &Reader::everything(), Some(true), 50).unwrap();
    assert_eq!(
        stale.total, 1,
        "an edited body returns the pair to the queue"
    );
    assert!(stale.rows[0].stale);
    assert_eq!(
        triage::list(&conn, &Reader::everything(), Some(false), 50)
            .unwrap()
            .total,
        0
    );

    // A fresh read writes a new verdict; the old one stays in the log but is no longer standing.
    judge(
        &conn,
        &["alpha", "beta"],
        "delete",
        Some("now clearly superseded"),
    );
    let fresh = triage::list(&conn, &Reader::everything(), Some(false), 50).unwrap();
    assert_eq!(fresh.total, 1);
    assert_eq!(fresh.rows[0].verdict, "delete");
    assert!(!fresh.rows[0].stale);
    let log: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_triage", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        log, 2,
        "append-only ledger keeps the invalidated occurrence"
    );
}

#[test]
fn invalid_verdicts_keys_and_missing_memories_are_refused() {
    let (_dir, conn) = open();
    seed(&conn, "alpha", "first text", "");

    let pen = Pen::new("tester").unwrap();
    let keys = vec!["alpha".to_string(), "beta".to_string()];
    let err = triage::record(&conn, &Reader::everything(), &pen, &keys, "leave", None)
        .expect_err("missing memory");
    assert!(format!("{err}").contains("no such memory: beta"), "{err}");

    let keys = vec!["alpha".to_string(), "alpha".to_string()];
    assert!(triage::record(&conn, &Reader::everything(), &pen, &keys, "leave", None).is_err());

    let keys = vec!["alpha".to_string()];
    assert!(triage::record(&conn, &Reader::everything(), &pen, &keys, "leave", None).is_err());

    let keys = vec!["alpha".to_string(), "beta".to_string()];
    assert!(triage::record(&conn, &Reader::everything(), &pen, &keys, "maybe", None).is_err());
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_triage", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "refusals write nothing");
}

#[test]
fn a_pair_with_an_invisible_memory_cannot_be_triaged_or_listed() {
    let (_dir, conn) = open();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('other', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    seed(&conn, "public-one", "visible to tester", "");
    seed(&conn, "private-one", "for other only", "pen:other");

    let reader = Reader::pen("tester");
    let pen = Pen::new("tester").unwrap();
    let keys = vec!["public-one".to_string(), "private-one".to_string()];
    let err = triage::record(&conn, &reader, &pen, &keys, "leave", None)
        .expect_err("hidden key is not readable");
    assert!(
        format!("{err}").contains("no such memory: private-one"),
        "{err}"
    );

    // A verdict recorded with full visibility is hidden from a reader who lost one side.
    judge(&conn, &["public-one", "private-one"], "leave", None);
    assert_eq!(
        triage::list(&conn, &Reader::pen("tester"), None, 50)
            .unwrap()
            .total,
        0,
        "a pair is listed only while both memories are visible"
    );
    assert_eq!(
        triage::list(&conn, &Reader::everything(), None, 50)
            .unwrap()
            .total,
        1
    );
}

#[test]
fn the_triage_params_have_no_by_argument() {
    let with_by = serde_json::json!({
        "keys": ["a", "b"],
        "verdict": "leave",
        "by": "tester"
    });
    assert!(
        serde_json::from_value::<ellmephant::mcp::TriageParams>(with_by).is_err(),
        "`by` is not an accepted argument: the store stamps the PROVEN pen"
    );
    let ok = serde_json::json!({
        "keys": ["a", "b"],
        "verdict": "leave",
        "note": "read both"
    });
    let parsed = serde_json::from_value::<ellmephant::mcp::TriageParams>(ok).expect("payload");
    assert_eq!(parsed.verdict, "leave");
    assert_eq!(parsed.note.as_deref(), Some("read both"));
}

#[test]
fn list_respects_limit_and_reports_the_true_total() {
    let (_dir, conn) = open();
    for i in 0..3 {
        seed(&conn, &format!("a{i}"), "one", "");
        seed(&conn, &format!("b{i}"), "two", "");
        let a = format!("a{i}");
        let b = format!("b{i}");
        triage::record(
            &conn,
            &Reader::everything(),
            &Pen::new("tester").unwrap(),
            &[a, b],
            "leave",
            None,
        )
        .unwrap();
    }
    let list = triage::list(&conn, &Reader::everything(), None, 2).unwrap();
    assert_eq!((list.total, list.returned, list.limit), (3, 2, 2));
    assert_eq!(list.rows.len(), 2);
}
