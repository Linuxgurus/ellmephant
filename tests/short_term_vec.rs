use std::collections::HashSet;

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder};
use ellmephant::error::{Error, Result};
use ellmephant::names::{Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::short_term_vec::{self, DEFAULT_LIMIT};
use ellmephant::store::{self, Memory, encode, stats};
use rusqlite::{Connection, params};

const DIM: usize = 8;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn insert(
    conn: &Connection,
    information: &str,
    pen: &str,
    audience: Option<&str>,
    expiration: Option<&str>,
    created: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, audience, expiration, created) \
         VALUES (?1, ?2, ?3, ?4, coalesce(?5, datetime('now')))",
        params![information, pen, audience, expiration, created],
    )
    .expect("insert short_term");
    conn.last_insert_rowid()
}

fn encoded_at(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row(
        "SELECT encoded_at FROM short_term WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .expect("encoded_at")
}

fn memory(key: &str, body: &str) -> Memory {
    Memory {
        key: Key::new(key).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

#[test]
fn a_pending_row_encodes_once_and_writes_its_vector_beside_the_row() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let info = "the gateway is a pod, not a VIP";
    let id = insert(&conn, info, "stet", None, None, None);

    assert!(encoded_at(&conn, id).is_none());
    assert_eq!(short_term_vec::count(&conn).unwrap(), 0);

    assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());

    assert!(encoded_at(&conn, id).is_some());
    assert_eq!(
        short_term_vec::get(&conn, id).unwrap().expect("vector"),
        embedder.embed_one(info).unwrap()
    );
    assert_eq!(short_term_vec::count(&conn).unwrap(), 1);

    let stamp = encoded_at(&conn, id);
    assert!(
        !short_term_vec::encode_one(&conn, &embedder, id).unwrap(),
        "an encoded row is never re-encoded"
    );
    assert_eq!(encoded_at(&conn, id), stamp);
}

#[test]
fn a_failed_embed_leaves_the_row_unencoded_for_retry() {
    struct Broken;

    impl Embedder for Broken {
        fn dim(&self) -> usize {
            DIM
        }
        fn model_id(&self) -> &str {
            "broken"
        }
        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(Error::Config("no vector".into()))
        }
    }

    let (_dir, conn) = store();
    let id = insert(&conn, "a fact that will fail", "stet", None, None, None);
    assert!(short_term_vec::encode_one(&conn, &Broken, id).is_err());
    assert!(encoded_at(&conn, id).is_none());
    assert_eq!(short_term_vec::count(&conn).unwrap(), 0);
}

#[test]
fn semantic_returns_the_encoded_item_not_the_unencoded_one() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let encoded = insert(
        &conn,
        "gateway is a pod",
        "stet",
        Some("public"),
        None,
        None,
    );
    let unencoded = insert(
        &conn,
        "gateway is a VIP",
        "stet",
        Some("public"),
        None,
        None,
    );
    assert!(short_term_vec::encode_one(&conn, &embedder, encoded).unwrap());

    let reader = Reader::pen(&Pen::new("stet").unwrap());
    let items =
        short_term_vec::short_term_semantic(&conn, &embedder, "gateway", DEFAULT_LIMIT, &reader)
            .unwrap();

    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, encoded);
    assert_eq!(items[0].information, "gateway is a pod");
    assert!(items[0].provisional);
    assert!(items.iter().all(|i| i.id != unencoded));
}

#[test]
fn semantic_excludes_expired_filed_and_wrong_pen_rows() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let live = insert(
        &conn,
        "gateway public fact",
        "stet",
        Some("public"),
        None,
        None,
    );
    let expired = insert(
        &conn,
        "gateway expired fact",
        "stet",
        Some("public"),
        Some("2099-01-01 00:00:00"),
        None,
    );
    let filed = insert(
        &conn,
        "gateway filed fact",
        "stet",
        Some("public"),
        None,
        None,
    );
    let private = insert(&conn, "gateway private fact", "stet", None, None, None);
    for id in [live, expired, filed, private] {
        assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());
    }
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired],
    )
    .unwrap();
    conn.execute(
        "UPDATE short_term SET status = 'filed' WHERE id = ?1",
        [filed],
    )
    .unwrap();

    let stet = Reader::pen(&Pen::new("stet").unwrap());
    let ids: Vec<i64> =
        short_term_vec::short_term_semantic(&conn, &embedder, "gateway", DEFAULT_LIMIT, &stet)
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect();
    assert!(ids.contains(&live));
    assert!(ids.contains(&private));
    assert!(!ids.contains(&expired));
    assert!(!ids.contains(&filed));

    let james = Reader::pen(&Pen::new("james").unwrap());
    let ids: Vec<i64> =
        short_term_vec::short_term_semantic(&conn, &embedder, "gateway", DEFAULT_LIMIT, &james)
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect();
    assert_eq!(
        ids,
        vec![live],
        "public is visible; NULL audience stays with its pen"
    );
}

#[test]
fn semantic_default_limit_is_ten() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    for _ in 0..12 {
        let id = insert(
            &conn,
            "gateway repeated fact",
            "stet",
            Some("public"),
            None,
            None,
        );
        assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());
    }
    let reader = Reader::pen(&Pen::new("stet").unwrap());
    let items =
        short_term_vec::short_term_semantic(&conn, &embedder, "gateway", DEFAULT_LIMIT, &reader)
            .unwrap();
    assert_eq!(items.len(), 10);
    assert!(items.iter().all(|i| i.provisional));
}

#[test]
fn counts_reports_the_backlog_and_oldest_age_and_ignores_expired_rows() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let reader = Reader::everything();

    let empty = stats::compute(&conn, &reader).unwrap();
    assert_eq!(empty.short_term_pending, 0);
    assert_eq!(empty.short_term_oldest_unencoded_age_s, None);

    let id = insert(&conn, "a fact waiting to encode", "stet", None, None, None);
    conn.execute(
        "UPDATE short_term SET created = datetime('now', '-10 seconds') WHERE id = ?1",
        [id],
    )
    .unwrap();
    let expired = insert(
        &conn,
        "an expired fact owes nothing",
        "stet",
        None,
        Some("2000-01-01 00:00:00"),
        Some("2000-01-01 00:00:00"),
    );
    let counts = short_term_vec::counts(&conn).unwrap();
    assert_eq!(counts.pending, 1);
    assert!(
        counts.oldest_s.is_some_and(|age| age >= 9),
        "the pending row has an age"
    );
    let s = stats::compute(&conn, &reader).unwrap();
    assert_eq!(s.short_term_pending, 1);
    assert_eq!(s.short_term_oldest_unencoded_age_s, counts.oldest_s);
    assert!(encoded_at(&conn, expired).is_none());

    assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());
    let _ = id;
    let counts = short_term_vec::counts(&conn).unwrap();
    assert_eq!(counts.pending, 0, "encoded and expired rows are not owed");
    assert_eq!(counts.oldest_s, None);
    let s = stats::compute(&conn, &reader).unwrap();
    assert_eq!(s.short_term_pending, 0);
    assert_eq!(s.short_term_oldest_unencoded_age_s, None);
}

#[test]
fn filed_rows_are_not_pending_and_do_not_count_as_backlog() {
    let (_dir, conn) = store();
    let filed = insert(&conn, "already filed", "stet", None, None, None);
    conn.execute(
        "UPDATE short_term SET status = 'filed', created = datetime('now', '-100 seconds') \
          WHERE id = ?1",
        [filed],
    )
    .unwrap();
    let pending = insert(&conn, "still waiting", "stet", None, None, None);
    conn.execute(
        "UPDATE short_term SET created = datetime('now', '-5 seconds') WHERE id = ?1",
        [pending],
    )
    .unwrap();

    let skip = HashSet::new();
    assert_eq!(
        short_term_vec::next_pending(&conn, &skip)
            .unwrap()
            .expect("a pending row")
            .id,
        pending,
        "the older filed row is not drained"
    );
    assert!(short_term_vec::claim(&conn, filed).unwrap().is_none());
    let counts = short_term_vec::counts(&conn).unwrap();
    assert_eq!(counts.pending, 1);
    assert!(
        counts.oldest_s.is_some_and(|age| (3..90).contains(&age)),
        "the filed row's older created stamp is not the oldest owed"
    );

    conn.execute(
        "UPDATE short_term SET status = 'filed' WHERE id = ?1",
        [pending],
    )
    .unwrap();
    assert!(
        short_term_vec::next_pending(&conn, &skip)
            .unwrap()
            .is_none()
    );
    let counts = short_term_vec::counts(&conn).unwrap();
    assert_eq!(counts.pending, 0);
    assert_eq!(counts.oldest_s, None);
}

#[test]
fn semantic_finds_a_candidate_past_4096_vectors() {
    let (_dir, conn) = store();
    short_term_vec::ensure(&conn, DIM).unwrap();
    let filler = [1.0_f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let needle = [0.0_f32, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let tx = conn.unchecked_transaction().unwrap();
    for _ in 0..4096 {
        let id = insert(
            &tx,
            "filed filler closer than the needle",
            "stet",
            Some("public"),
            None,
            None,
        );
        tx.execute("UPDATE short_term SET status = 'filed' WHERE id = ?1", [id])
            .unwrap();
        short_term_vec::upsert(&tx, id, &filler).unwrap();
    }
    let target = insert(
        &tx,
        "the visible needle",
        "stet",
        Some("public"),
        None,
        None,
    );
    short_term_vec::upsert(&tx, target, &needle).unwrap();
    tx.commit().unwrap();

    assert_eq!(short_term_vec::count(&conn).unwrap(), 4097);
    let query = filler;
    let all = short_term_vec::knn(&conn, &query, 5000).unwrap();
    assert_eq!(
        all.len(),
        4097,
        "an unbounded k pages through <=4096 candidate batches"
    );
    assert!(all.iter().any(|(id, _)| *id == target));

    let reader = Reader::pen(&Pen::new("stet").unwrap());
    let items =
        short_term_vec::short_term_semantic_with_vector(&conn, &query, DEFAULT_LIMIT, &reader)
            .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, target);
    assert!(items[0].provisional);
}

#[test]
fn short_term_encoding_does_not_overload_the_memory_queue() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let _spec = ellmephant::embed::VecSpec::of(&embedder);
    store::add(&conn, &memory("queued", "owed a memory vector")).unwrap();
    let id = info_id(&conn);
    assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());

    let s = stats::compute(&conn, &Reader::everything()).unwrap();
    assert_eq!(s.encode_pending, 1);
    assert_eq!(s.short_term_pending, 0);
    assert_eq!(s.short_term_oldest_unencoded_age_s, None);

    assert_eq!(encode::drain(&conn, &embedder, 10).unwrap(), 1);
    let s = stats::compute(&conn, &Reader::everything()).unwrap();
    assert_eq!(s.encode_pending, 0);
    assert_eq!(s.encode_oldest_s, None);
}

fn info_id(conn: &Connection) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen) VALUES ('a short fact', 'stet')",
        [],
    )
    .unwrap();
    conn.last_insert_rowid()
}

#[test]
fn semantic_search_writes_no_visits_or_audit() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(DIM);
    let id = insert(
        &conn,
        "gateway public fact",
        "stet",
        Some("public"),
        None,
        None,
    );
    assert!(short_term_vec::encode_one(&conn, &embedder, id).unwrap());
    let infos_before: i64 = conn
        .query_row("SELECT count(*) FROM private_read", [], |r| r.get(0))
        .unwrap();
    let reader = Reader::pen(&Pen::new("stet").unwrap());
    let items =
        short_term_vec::short_term_semantic(&conn, &embedder, "gateway", DEFAULT_LIMIT, &reader)
            .unwrap();
    assert_eq!(items.len(), 1);
    let infos_after: i64 = conn
        .query_row("SELECT count(*) FROM private_read", [], |r| r.get(0))
        .unwrap();
    assert_eq!(infos_before, infos_after);
    let visits: i64 = conn
        .query_row("SELECT coalesce(sum(visits), 0) FROM memory", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(visits, 0);
}
