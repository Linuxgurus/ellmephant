use ellmephant::names::Key;
mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder, VecSpec, projection};
use ellmephant::index::vec;
use ellmephant::store::audience::Reader;
use ellmephant::store::{self, Memory, links, maintain, short_term_vec};
use rusqlite::{Connection, params};

fn memory(key: &str, body: &str, tags_: &[&str]) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        tags: tags_.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn add(conn: &Connection, embedder: &dyn Embedder, key: &str, body: &str, tags_: &[&str]) -> i64 {
    common::add_now(conn, embedder, &memory(key, body, tags_))
        .expect("add")
        .0
}

fn meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT v FROM meta WHERE k = ?1", params![key], |r| {
        r.get(0)
    })
    .ok()
}

fn edge_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM memory_link", [], |r| r.get(0))
        .expect("count edges")
}

fn insert_short_term(conn: &Connection, information: &str) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen) VALUES (?1, 'stet')",
        params![information],
    )
    .expect("insert short_term");
    conn.last_insert_rowid()
}

fn short_term_encoded_at(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row(
        "SELECT encoded_at FROM short_term WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .expect("encoded_at")
}

#[test]
fn reembed_with_a_different_dim_recreates_vec_and_updates_meta() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let small = HashEmbedder::new(8);
    add(&conn, &small, "a", "alpha beta", &[]);
    add(&conn, &small, "b", "gamma delta", &[]);
    assert_eq!(vec::stored_dim(&conn).unwrap(), Some(8));

    let wide = HashEmbedder::new(16);
    let spec = VecSpec::of(&wide);
    let report = maintain::reembed(&conn, &spec, "test instruction").expect("reembed");
    assert!(report.rebuilt, "a dimension change recreates the tables");
    assert_eq!(
        (report.queued, report.dim),
        (2, 16),
        "every row is owed a vector at the new width"
    );
    common::settle(&conn, &wide);

    assert_eq!(vec::stored_dim(&conn).unwrap(), Some(16));
    assert_eq!(meta(&conn, "dim").as_deref(), Some("16"));
    assert_eq!(meta(&conn, "model").as_deref(), Some(wide.model_id()));
    assert_eq!(
        meta(&conn, "instruction").as_deref(),
        Some("test instruction")
    );

    assert_eq!(vec::count(&conn).unwrap(), 2, "every row indexed");
    for key in ["a", "b"] {
        let mem = store::get(&conn, key).unwrap().unwrap();
        let id = mem.id.unwrap();
        assert_eq!(vec::get(&conn, id).unwrap().unwrap().len(), 16);
        let want = wide
            .embed_one(&projection::embed_document(&mem.key, &mem.title, &mem.body))
            .expect("wide vector");
        assert_eq!(
            vec::get(&conn, id).unwrap().unwrap(),
            want,
            "the re-embed wrote the wide model's vector for this document"
        );
    }
}

#[test]
fn reembed_same_dim_repairs_missing_vectors_and_is_stable() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    let a = add(&conn, &embedder, "a", "alpha", &[]);
    add(&conn, &embedder, "b", "beta", &[]);

    common::in_tx(&conn, |tx| vec::delete(tx, a)).unwrap();
    assert_eq!(vec::count(&conn).unwrap(), 1);

    let spec = VecSpec::of(&embedder);
    let report = maintain::reembed(&conn, &spec, "").expect("reembed");
    assert!(!report.rebuilt, "same dim keeps the table");
    assert_eq!(report.queued, 2, "a rebuild is always-full");
    common::settle(&conn, &embedder);
    assert_eq!(vec::count(&conn).unwrap(), 2, "the missing vector is back");

    let before = vec::get(&conn, a).unwrap();
    let again = maintain::reembed(&conn, &spec, "").expect("reembed again");
    assert_eq!(
        again.queued, 2,
        "and it is full every time — that is the cost"
    );
    assert_eq!(
        vec::get(&conn, a).unwrap(),
        before,
        "the same text embeds to the same vector, so a rebuild is stable"
    );
}

#[test]
fn reembed_requeues_everything_when_the_projection_changed() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha", &[]);
    add(&conn, &embedder, "b", "beta", &[]);
    let spec = VecSpec::of(&embedder);

    assert_eq!(maintain::reembed(&conn, &spec, "").unwrap().queued, 2);
    assert!(!vec::projection_stale(&conn).unwrap());

    conn.execute("UPDATE meta SET v = 'moved' WHERE k = 'projection'", [])
        .unwrap();
    assert!(vec::projection_stale(&conn).unwrap(), "precondition");

    let report = maintain::reembed(&conn, &spec, "").unwrap();
    assert!(!report.rebuilt, "the width did not change");
    assert_eq!(
        report.queued, 2,
        "a projection change owes EVERY row a vector"
    );
    common::settle(&conn, &embedder);
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 0);
    assert!(
        !vec::projection_stale(&conn).unwrap(),
        "and the store is back in step"
    );
}

#[test]
fn reembed_records_the_projection_fingerprint() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha beta", &[]);

    assert!(
        meta(&conn, "projection").is_some(),
        "the baseline is recorded on first use"
    );
    assert!(!vec::projection_stale(&conn).unwrap());

    maintain::reembed(&conn, &VecSpec::of(&embedder), "").expect("reembed");
    assert_eq!(
        meta(&conn, "projection").as_deref(),
        Some(projection::fingerprint().as_str()),
        "reembed writes the current projection fingerprint"
    );
    assert!(!vec::projection_stale(&conn).unwrap());
}

#[test]
fn reembed_with_a_different_dim_recreates_short_term_vec_and_resets_encoded_at() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let small = HashEmbedder::new(8);
    add(&conn, &small, "a", "alpha beta", &[]);
    let short = insert_short_term(&conn, "gateway is a pod");
    assert!(short_term_vec::encode_one(&conn, &small, short).unwrap());
    assert_eq!(short_term_vec::get(&conn, short).unwrap().unwrap().len(), 8);

    let wide = HashEmbedder::new(16);
    let report =
        maintain::reembed(&conn, &VecSpec::of(&wide), "test instruction").expect("reembed");
    assert!(report.rebuilt, "a dimension change recreates the tables");
    assert_eq!(
        short_term_vec::count(&conn).unwrap(),
        0,
        "old-width short-term vectors are dropped"
    );
    assert!(
        short_term_encoded_at(&conn, short).is_none(),
        "short-term rows owe a vector at the new width"
    );
    assert!(
        short_term_vec::encode_one(&conn, &wide, short).unwrap(),
        "the recreated table accepts the new width"
    );
    assert_eq!(
        short_term_vec::get(&conn, short).unwrap().unwrap().len(),
        16
    );
}

#[test]
fn reembed_same_dim_clears_short_term_vec_and_resets_encoded_at() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha beta", &[]);
    let short = insert_short_term(&conn, "gateway is a pod");
    assert!(short_term_vec::encode_one(&conn, &embedder, short).unwrap());

    let report =
        maintain::reembed(&conn, &VecSpec::of(&embedder), "different model").expect("reembed");
    assert!(!report.rebuilt, "the width did not change");
    assert_eq!(short_term_vec::count(&conn).unwrap(), 0);
    assert!(short_term_encoded_at(&conn, short).is_none());
    assert!(short_term_vec::encode_one(&conn, &embedder, short).unwrap());
    assert_eq!(short_term_vec::count(&conn).unwrap(), 1);
}

#[test]
fn a_projection_rebuild_clears_short_term_vec_and_resets_encoded_at() {
    let (_dir, paths) = temp_store();
    let embedder = HashEmbedder::new(8);
    let short = {
        let conn = db::open(&paths).expect("open");
        add(&conn, &embedder, "a", "alpha beta", &[]);
        let short = insert_short_term(&conn, "gateway is a pod");
        assert!(short_term_vec::encode_one(&conn, &embedder, short).unwrap());
        conn.execute("UPDATE meta SET v = 'moved' WHERE k = 'projection'", [])
            .expect("make the projection stale");
        short
    };

    let conn = db::open(&paths).expect("re-open triggers the rebuild");
    assert_eq!(short_term_vec::count(&conn).unwrap(), 0);
    assert!(short_term_encoded_at(&conn, short).is_none());
    assert!(short_term_vec::encode_one(&conn, &embedder, short).unwrap());
    assert_eq!(short_term_vec::count(&conn).unwrap(), 1);
}

#[test]
fn reembed_rebuilds_the_link_graph_from_the_bodies() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    let a = add(&conn, &embedder, "a", "points at [[b]]", &[]);
    add(&conn, &embedder, "b", "the target", &[]);
    assert_eq!(edge_count(&conn), 1);

    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel) VALUES (?1, 'ghost', 'memory', 'see')",
        params![a],
    )
    .expect("stale edge");
    assert_eq!(edge_count(&conn), 2, "[[b]] plus the stale [[ghost]]");

    let report = maintain::reembed(&conn, &VecSpec::of(&embedder), "").expect("reembed");
    assert_eq!(report.linked, 2, "both rows were re-parsed");
    assert_eq!(
        edge_count(&conn),
        1,
        "the stale edge is gone; [[b]] remains"
    );
    assert!(
        links::dangling(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn reparse_applies_the_code_span_rule_to_an_existing_body() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    let a = add(&conn, &embedder, "doc", "write `[[key]]` to link", &[]);
    assert_eq!(edge_count(&conn), 0);

    conn.execute(
        "INSERT INTO memory_link (from_id, to_key, to_type, rel) VALUES (?1, 'key', 'memory', 'see')",
        params![a],
    )
    .expect("legacy edge");
    assert_eq!(edge_count(&conn), 1);

    maintain::reembed(&conn, &VecSpec::of(&embedder), "").expect("reembed");
    assert_eq!(
        edge_count(&conn),
        0,
        "the code-span token is no longer an edge"
    );
}

#[test]
fn the_legacy_index_is_copied_not_reembedded() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let id = store::add(&conn, &memory("a", "alpha", &[]))
        .expect("write")
        .0;

    conn.execute_batch(
        "DROP TABLE IF EXISTS document_vec;
         DROP TABLE IF EXISTS document_vec_deleted;
         CREATE VIRTUAL TABLE memory_vec USING vec0(
           memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);",
    )
    .expect("legacy shape");
    conn.execute(
        "INSERT INTO memory_vec(memory_id, embedding) VALUES(?1, ?2)",
        params![id, vec::to_blob(&[1.0, 0.0, 0.0, 0.0])],
    )
    .expect("legacy vector");

    vec::ensure(&conn, 4).expect("migrate");

    assert_eq!(
        vec::count(&conn).expect("count"),
        1,
        "the vector came across"
    );
    assert!(
        vec::get(&conn, id).expect("get").is_some(),
        "under the same id, because a memory's id is its vector id"
    );
    assert_eq!(
        vec::keys_of(&conn, "memory").expect("keys"),
        vec!["a"],
        "and it knows which document it belongs to"
    );
    let legacy: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'memory_vec'",
            [],
            |r| r.get(0),
        )
        .expect("lookup");
    assert_eq!(legacy, 0, "the old table is gone once copied");
}

#[test]
fn a_delete_moves_the_vector_to_the_tombstone_index() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let (id, _) = store::add(&conn, &memory("gone", "to be deleted", &[])).expect("write");
    common::settle(&conn, &embedder);
    assert!(vec::get(&conn, id).expect("get").is_some(), "indexed");

    assert!(store::delete(&conn, &Key::new("gone").unwrap(), None).expect("delete"));

    assert!(
        vec::get(&conn, id).expect("get").is_none(),
        "no normal search can reach it"
    );
    assert_eq!(
        vec::count_deleted(&conn).expect("tombstones"),
        1,
        "but the store still knows it existed"
    );
    assert_eq!(vec::count(&conn).expect("live"), 0);
}

#[test]
fn a_half_copied_legacy_index_completes_without_duplicating() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let a = store::add(&conn, &memory("a", "alpha", &[]))
        .expect("write")
        .0;
    let b = store::add(&conn, &memory("b", "beta", &[]))
        .expect("write")
        .0;

    conn.execute_batch(
        "DROP TABLE IF EXISTS document_vec;
         DROP TABLE IF EXISTS document_vec_deleted;
         CREATE VIRTUAL TABLE memory_vec USING vec0(
           memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);
         INSERT INTO memory_vec(memory_id, embedding) VALUES
           (1, X'0000803F000000000000000000000000'),
           (2, X'0000803F000000000000000000000000');",
    )
    .expect("legacy shape");

    vec::ensure(&conn, 4).expect("first ensure migrates");
    conn.execute_batch(
        "DROP TABLE document_vec_deleted;
         CREATE VIRTUAL TABLE document_vec_deleted USING vec0(
           vector_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine,
           type text PARTITION KEY, +key TEXT, +deleted_at TEXT);
         CREATE VIRTUAL TABLE memory_vec USING vec0(
           memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);
         INSERT INTO memory_vec(memory_id, embedding) VALUES (1, X'0000803F000000000000000000000000');",
    )
    .expect("re-create the legacy table with an already-copied id");

    let done = vec::ensure(&conn, 4);
    assert!(done.is_ok(), "a half-copied index must complete: {done:?}");
    assert_eq!(
        vec::count(&conn).expect("count"),
        2,
        "no duplicates, no loss"
    );
    let rows: Vec<i64> = {
        let mut st = conn
            .prepare("SELECT vector_id FROM document_vec ORDER BY vector_id")
            .expect("prepare");
        st.query_map([], |r| r.get(0))
            .expect("query")
            .collect::<rusqlite::Result<Vec<i64>>>()
            .expect("rows")
    };
    assert_eq!(rows, vec![a, b], "each id appears exactly once");
    let legacy: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'memory_vec'",
            [],
            |r| r.get(0),
        )
        .expect("lookup");
    assert_eq!(legacy, 0, "and the legacy table is gone at the end");
}

#[test]
fn opening_the_store_migrates_the_index_without_any_write() {
    let (_dir, paths) = temp_store();
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let id = {
        let conn = db::open(&paths).expect("open");
        let (id, _) = store::add(&conn, &memory("a", "alpha", &[])).expect("write");
        common::settle(&conn, &embedder);
        conn.execute_batch(
            "DROP TABLE IF EXISTS document_vec;
             DROP TABLE IF EXISTS document_vec_deleted;
             CREATE VIRTUAL TABLE memory_vec USING vec0(
               memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);",
        )
        .expect("legacy shape");
        conn.execute(
            "INSERT INTO memory_vec(memory_id, embedding) VALUES(?1, ?2)",
            params![id, vec::to_blob(&[1.0, 0.0, 0.0, 0.0])],
        )
        .expect("legacy vector");
        conn.execute("DELETE FROM encode_queue", [])
            .expect("empty queue");
        id
    };

    let conn = db::open(&paths).expect("re-open");
    assert_eq!(
        vec::count(&conn).expect("count"),
        1,
        "the index exists and holds the vector"
    );
    assert!(
        vec::get(&conn, id).expect("get").is_some(),
        "under the memory's id, migrated, with no write to trigger it"
    );
    assert_eq!(
        vec::keys_of(&conn, "memory").expect("keys"),
        vec!["a"],
        "and knows which document it belongs to"
    );
}

#[test]
fn a_deleted_document_moves_to_the_graveyard_and_is_found_by_asking() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    let (id, _) = store::add(
        &conn,
        &memory("buried", "the velero restore rehearsal notes", &[]),
    )
    .expect("write");
    common::settle(&conn, &embedder);

    let query = embedder
        .embed_one(&projection::embed_document(
            "buried",
            "buried",
            "the velero restore rehearsal notes",
        ))
        .expect("query vector");
    let hint = vec::Knn {
        k: 5,
        max_distance: None,
    };

    assert!(
        vec::knn_deleted(&conn, &query, &hint)
            .expect("graveyard")
            .is_empty(),
        "no tombstones before a delete"
    );

    assert!(store::delete(&conn, &Key::new("buried").unwrap(), None).expect("delete"));

    assert_eq!(
        vec::count(&conn).expect("live"),
        0,
        "gone from the live index"
    );
    assert!(
        vec::get(&conn, id).expect("get").is_none(),
        "no live vector for the id"
    );

    let buried = vec::knn_deleted(&conn, &query, &hint).expect("graveyard");
    assert_eq!(buried.len(), 1, "the graveyard finds it");
    assert_eq!(buried[0].key, "buried");
    assert_eq!(buried[0].kind, "memory");
    assert!(!buried[0].deleted_at.is_empty(), "and says when it went");
}

#[test]
fn a_half_deleted_row_can_be_deleted_again() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let (id, _) = store::add(&conn, &memory("tomb", "half deleted", &[])).expect("write");
    common::settle(&conn, &embedder);

    let vector = vec::get(&conn, id).expect("get").expect("indexed");
    common::in_tx(&conn, |tx| vec::delete(tx, id)).expect("first half: tombstone");
    conn.execute(
        "INSERT INTO document_vec(vector_id, embedding, type, key) VALUES (?1, ?2, 'memory', 'tomb')",
        rusqlite::params![id, vec::to_blob(&vector)],
    )
    .expect("put the live vector back, as an interrupted delete leaves it");

    common::in_tx(&conn, |tx| vec::delete(tx, id))
        .expect("a half-deleted row must still be deletable");
    assert!(
        vec::get(&conn, id).expect("get").is_none(),
        "and it is gone now"
    );
    assert_eq!(
        vec::count_deleted(&conn).expect("tombstones"),
        1,
        "one tombstone, not two"
    );
}

#[test]
fn maintain_reparse_rebuilds_edges_and_counts_them() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "see [[b]]", &[]);
    add(&conn, &embedder, "b", "target", &[]);
    let report = maintain::reparse(&conn).expect("reparse");
    assert_eq!(report.rows, 2);
    assert_eq!(report.edges, 1);
    assert_eq!(edge_count(&conn), 1);
}
