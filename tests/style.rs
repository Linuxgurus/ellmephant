//! #274 — the written smart-caveman ruler, advisory on write and never a refusal.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::{self as store, style};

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
