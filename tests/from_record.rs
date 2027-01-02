//! #258 — `from_record`: the promoter's stamp on a memory row.
use ellmephant::names::{Key, Pen};

use crate::common;

use common::temp_store;
use ellmephant::db;
use ellmephant::store::record::{self, NewRecord};
use ellmephant::store::{self, links};
use rusqlite::Connection;

fn open() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn add_record(conn: &Connection, summary: &str) -> i64 {
    record::append(
        conn,
        &NewRecord {
            source: "hygiene",
            kind: "run",
            level: None,
            status: Some("ok"),
            summary,
            detail: None,
            payload: None,
            subject: None,
            trace_id: None,
            dedupe_key: None,
            actor: Some("tester"),
            promoted_to: None,
            keep_until: None,
        },
        "2026-12-18 06:00:00",
    )
    .expect("record")
    .0
}

fn upsert(
    conn: &Connection,
    key: &str,
    title: &str,
    body: &str,
    from_record: Option<i64>,
) -> store::MergeOutcome {
    store::merge(
        conn,
        &store::Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap()),
            title: Some(title.to_string()),
            body: Some(body.to_string()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            from_record,
            ..Default::default()
        },
    )
    .expect("upsert")
}

#[test]
fn from_record_is_stamped_echoed_and_survives_record_prune() {
    let (_dir, conn) = open();
    let rec = add_record(&conn, "a finding worth promoting");
    let out = upsert(
        &conn,
        "finding",
        "A finding",
        "the durable claim",
        Some(rec),
    );
    assert_eq!(out.from_record, Some(rec), "the reply echoes the stamp");
    let mem = store::get(&conn, "finding").unwrap().unwrap();
    assert_eq!(mem.from_record, Some(rec));

    // A later prune/removal of the record leaves the memory's stamp alone and does not block writes.
    conn.execute("DELETE FROM record WHERE id = ?1", [rec])
        .unwrap();
    let updated = upsert(
        &conn,
        "finding",
        "A finding",
        "the durable claim, refined",
        None,
    );
    assert_eq!(
        updated.from_record,
        Some(rec),
        "an update preserves its stamp"
    );
    assert_eq!(
        store::get(&conn, "finding").unwrap().unwrap().from_record,
        Some(rec)
    );
}

#[test]
fn an_unknown_record_id_is_refused_and_writes_nothing() {
    let (_dir, conn) = open();
    let err = store::merge(
        &conn,
        &store::Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("ghost").unwrap()),
            title: Some("Ghost".to_string()),
            body: Some("body".to_string()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            from_record: Some(424242),
            ..Default::default()
        },
    )
    .expect_err("a typo record id is a lie");
    assert!(
        err.to_string().contains("from_record") && err.to_string().contains("424242"),
        "{err}"
    );
    assert!(store::get(&conn, "ghost").unwrap().is_none());

    let err = store::merge(
        &conn,
        &store::Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("neg").unwrap()),
            title: Some("Neg".to_string()),
            body: Some("body".to_string()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("tester").unwrap()),
            from_record: Some(-1),
            ..Default::default()
        },
    )
    .expect_err("negative id");
    assert!(err.to_string().contains("from_record"), "{err}");
    assert!(store::get(&conn, "neg").unwrap().is_none());
}

#[test]
fn keeper_keeps_its_own_stamp_on_merge_and_fold() {
    let (_dir, conn) = open();
    let rec_a = add_record(&conn, "record for a");
    let rec_b = add_record(&conn, "record for b");
    upsert(&conn, "keeper", "Keeper", "old body", Some(rec_a));
    upsert(
        &conn,
        "absorbed",
        "Absorbed",
        "missing line from absorbed",
        Some(rec_b),
    );

    links::merge_into(
        &conn,
        &Key::new("absorbed").unwrap(),
        &Key::new("keeper").unwrap(),
        Some(&Pen::new("tester").unwrap()),
    )
    .expect("merge");
    let keeper = store::get(&conn, "keeper").unwrap().unwrap();
    assert_eq!(
        keeper.from_record,
        Some(rec_a),
        "the keeper keeps its own stamp; two stamps are never merged"
    );
    assert!(keeper.body.contains("missing line from absorbed"));

    // Fold likewise preserves the keeper's stamp.
    upsert(&conn, "folded", "Folded", "a line to fold", Some(rec_b));
    links::fold_into(
        &conn,
        &Key::new("folded").unwrap(),
        &Key::new("keeper").unwrap(),
        Some(&Pen::new("tester").unwrap()),
    )
    .expect("fold");
    assert_eq!(
        store::get(&conn, "keeper").unwrap().unwrap().from_record,
        Some(rec_a)
    );
}

#[test]
fn a_memory_without_a_record_stamp_round_trips_as_none() {
    let (_dir, conn) = open();
    let out = upsert(&conn, "plain", "Plain", "no record", None);
    assert_eq!(out.from_record, None);
    assert_eq!(
        store::get(&conn, "plain").unwrap().unwrap().from_record,
        None
    );
}
