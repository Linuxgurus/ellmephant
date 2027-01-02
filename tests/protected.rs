use crate::common;
use ellmephant::names::Key;
use ellmephant::names::Pen;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

const DIM: usize = 8;

fn seeded_with(key: &str, tags: Vec<String>) -> (tempfile::TempDir, Connection, HashEmbedder) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: format!("{key} title"),
        body: format!("{key} body"),
        tags,
        ..Default::default()
    };
    common::add_now(&conn, &embedder, &mem).expect("seed a memory");
    (dir, conn, embedder)
}

fn seeded(key: &str) -> (tempfile::TempDir, Connection, HashEmbedder) {
    seeded_with(key, vec![store::PROTECTED.to_string()])
}

fn patch(key: &str, body: &str, asserted_by: Option<&str>) -> store::Patch {
    store::Patch {
        keep_until: None,
        key: Some(TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap()),
        acted_by: (asserted_by.map(str::to_string))
            .map(|v| TryInto::<ellmephant::names::Pen>::try_into(v).unwrap()),
        body: Some(body.to_string()),
        asserted_by: (asserted_by.map(str::to_string))
            .map(|v| TryInto::<ellmephant::names::Pen>::try_into(v).unwrap()),
        ..Default::default()
    }
}

#[test]
fn a_protected_memory_refuses_a_write_with_no_lease() {
    let (_dir, conn, embedder) = seeded("vault");
    let err = common::merge_now(&conn, &embedder, &patch("vault", "new", None))
        .expect_err("a protected row must refuse an unleased write");
    let msg = err.to_string();
    assert!(
        msg.contains("PROTECTED") && msg.contains("claim_acquire"),
        "the refusal must say what to do: {msg}"
    );
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'vault'", [], |r| {
            r.get(0)
        })
        .expect("row still there");
    assert_eq!(body, "vault body", "the refused write changed nothing");
}

#[test]
fn holding_the_lease_lets_the_holder_write_it() {
    let (_dir, conn, embedder) = seeded("vault");
    store::claim::acquire(&conn, "vault", &Pen::new("hands-mail-1:1").unwrap(), None)
        .expect("take the lease");

    common::merge_now(&conn, &embedder, &patch("vault", "leased write", None))
        .expect("the holder may write");

    let err = common::merge_now(
        &conn,
        &embedder,
        &patch("vault", "someone else", Some("James")),
    )
    .expect_err("a proven non-holder must be refused");
    assert!(err.to_string().contains("does not hold it"), "{err}");

    store::claim::release(&conn, "vault", &Pen::new("hands-mail-1:1").unwrap()).expect("release");
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'vault'", [], |r| {
            r.get(0)
        })
        .expect("row");
    assert_eq!(body, "leased write");
}

#[test]
fn deleting_a_protected_memory_needs_the_lease_too() {
    let (_dir, conn, _embedder) = seeded("vault");
    assert!(
        store::delete(&conn, &Key::new("vault").unwrap(), None).is_err(),
        "an unleased delete must be refused"
    );
    store::claim::acquire(&conn, "vault", &Pen::new("hands-mail-1:1").unwrap(), None)
        .expect("lease");
    assert!(store::delete(&conn, &Key::new("vault").unwrap(), None).expect("leased delete"));
}

#[test]
fn tagging_a_memory_protected_also_needs_a_lease() {
    let (_dir, conn, embedder) = seeded_with("plain", vec!["aspect".to_string()]);

    let mut ratchet = patch("plain", "plain body", None);
    ratchet.tags = Some(vec!["aspect".to_string(), store::PROTECTED.to_string()]);
    let err = common::merge_now(&conn, &embedder, &ratchet)
        .expect_err("protecting a memory must need a lease");
    assert!(err.to_string().contains("PROTECTED"), "{err}");

    store::claim::acquire(&conn, "plain", &Pen::new("owner").unwrap(), None)
        .expect("lease to protect");
    common::merge_now(&conn, &embedder, &ratchet).expect("under a lease it may be protected");

    let tags: String = conn
        .query_row("SELECT tags FROM memory WHERE key = 'plain'", [], |r| {
            r.get(0)
        })
        .expect("row");
    assert!(tags.contains(store::PROTECTED), "the tag landed: {tags}");
}
