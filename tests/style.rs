//! #274 — the written smart-caveman ruler: one definition, advisory on write, no writes when read.

mod common;

use common::{count, temp_store};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::audience::Reader;
use ellmephant::store::style::{self, GLUE_THRESHOLD};
use ellmephant::store::{self as store, Memory};
use rusqlite::Connection;

const DIM: usize = 64;

/// Terse: facts one line each, no hedges. A real row reads like this.
const TERSE: &str = "Migration 0046 drops `mail_cursor`.\n\
    Read is a flag on the letter.\n\
    `mail_next` sets it; `mail_index` does not.\n\
    Cursor storage moved into `mail`, beside the row it advances.\n\
    A failed write leaves that cursor untouched, so replay re-reads the same letter.\n\
    Flag semantics: set on read, cleared on delivery, never inferred from position.\n\
    Two cursors disagreeing is a bug in the writer, not a state to reconcile.";

/// Padded: the same job, done with glue.
const PADDED: &str = "It is important to note that the thing is really quite simple. \
    In order to do this, you just need to be aware of the fact that the whole process is \
    very straightforward and you will be able to get it done in no time at all. \
    It is not that the work is hard; it is simply that there are many small steps which \
    are only there because they were always there, and nobody has ever taken the time to \
    ask whether they are still needed, or whether they could be gone.";

fn seed(conn: &Connection, embedder: &HashEmbedder, key: &str, body: &str) {
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        tags: vec!["style".to_string()],
        ..Default::default()
    };
    common::add_now(conn, embedder, &mem).expect("add memory");
}

fn find<'a>(report: &'a style::Report, key: &str) -> Option<&'a style::Row> {
    report.rows.iter().find(|r| r.key == key)
}

#[test]
fn the_finder_names_only_the_rows_over_threshold_and_never_identity() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    seed(&conn, &embedder, "terse-claim", TERSE);
    seed(&conn, &embedder, "padded-claim", PADDED);
    seed(&conn, &embedder, "self-probe", PADDED);

    let report = style::find_seen(&conn, &Reader::everything(), 50).expect("find");

    assert!(find(&report, "terse-claim").is_none(), "{:?}", report.rows);
    let row = find(&report, "padded-claim").expect("padded row is nominated");
    assert!(row.reasons.contains(&"glue"), "{row:?}");
    assert!(row.reasons.contains(&"filler"), "{row:?}");
    assert!(row.metrics.glue > GLUE_THRESHOLD, "{row:?}");
    assert!(row.score > 0 && row.score <= 100, "{row:?}");
    assert!(
        find(&report, "self-probe").is_none(),
        "identity rows are prose by design"
    );
    assert_eq!(
        report.total,
        1,
        "only the one over-threshold non-identity row: {:?}",
        report.rows.iter().map(|r| &r.key).collect::<Vec<_>>()
    );
    assert_eq!(report.returned, 1);
    assert_eq!(
        report.skipped_identity, 1,
        "the identity exemption is visible, not inferred"
    );
}

#[test]
fn reading_the_style_report_writes_nothing_and_queues_no_encoder() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    seed(&conn, &embedder, "terse-claim", TERSE);
    seed(&conn, &embedder, "padded-claim", PADDED);

    let versions_before = count(&conn, "SELECT count(*) FROM memory_version");
    let queued_before = count(&conn, "SELECT count(*) FROM encode_queue");
    assert_eq!(queued_before, 0, "add_now settles the queue");

    let report = style::find_seen(&conn, &Reader::everything(), 50).expect("find");
    assert!(report.total >= 1);

    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory_version"),
        versions_before,
        "a read creates no version"
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM encode_queue"),
        queued_before,
        "a read queues no encoder work"
    );
}

#[test]
fn the_hint_is_advisory_on_write_and_the_row_still_lands() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    let out = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("written-padded").unwrap()),
            title: Some("written-padded".to_string()),
            body: Some(PADDED.to_string()),
            ..Default::default()
        },
    )
    .expect("a padded body is still a write");

    let hint = out.style.as_ref().expect("the reply carries the hint");
    assert!(hint.reasons.contains(&"glue"), "{hint:?}");
    assert!(hint.reasons.contains(&"filler"), "{hint:?}");
    assert_eq!(hint.spec, style::SPEC);

    let row = store::get(&conn, "written-padded")
        .expect("get")
        .expect("the row exists: the hint never refuses");
    assert!(row.body.contains("It is important"), "{row:?}");
}

#[test]
fn a_terse_write_carries_no_style_key() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    let out = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("written-terse").unwrap()),
            title: Some("written-terse".to_string()),
            body: Some(TERSE.to_string()),
            ..Default::default()
        },
    )
    .expect("merge");

    assert!(out.style.is_none(), "{:?}", out.style);
}
