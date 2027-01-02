use ellmephant::names::Key;
mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder, VecSpec, projection};
use ellmephant::index::vec;
use ellmephant::store::{self, Memory, maintain, short_term_vec};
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

    assert_eq!(vec::chunk_count(&conn).unwrap(), 2, "every row indexed");
    for key in ["a", "b"] {
        let mem = store::get(&conn, key).unwrap().unwrap();
        let id = mem.id.unwrap();
        assert_eq!(
            vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
                .unwrap()
                .unwrap()
                .len(),
            16
        );
        let want = wide
            .embed_one(&projection::embed_document(&mem.key, &mem.title, &mem.body))
            .expect("wide vector");
        assert_eq!(
            vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
                .unwrap()
                .unwrap(),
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

    common::in_tx(&conn, |tx| vec::delete_chunks(tx, a)).unwrap();
    assert_eq!(vec::chunk_count(&conn).unwrap(), 1);

    let spec = VecSpec::of(&embedder);
    let report = maintain::reembed(&conn, &spec, "").expect("reembed");
    assert!(!report.rebuilt, "same dim keeps the table");
    assert_eq!(report.queued, 2, "a rebuild is always-full");
    common::settle(&conn, &embedder);
    assert_eq!(
        vec::chunk_count(&conn).unwrap(),
        2,
        "the missing vector is back"
    );

    let before = vec::chunk_vector(&conn, a * vec::CHUNK_STRIDE).unwrap();
    let again = maintain::reembed(&conn, &spec, "").expect("reembed again");
    assert_eq!(
        again.queued, 2,
        "and it is full every time — that is the cost"
    );
    assert_eq!(
        vec::chunk_vector(&conn, a * vec::CHUNK_STRIDE).unwrap(),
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
fn reembed_never_touches_judged_links() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "the source", &[]);
    add(&conn, &embedder, "b", "the target", &[]);
    ellmephant::store::links::relate(
        &conn,
        &ellmephant::names::Key::new("a").unwrap(),
        &ellmephant::names::Key::new("b").unwrap(),
        "extends",
        &ellmephant::names::Pen::new("tester").unwrap(),
    )
    .expect("relate");
    assert_eq!(edge_count(&conn), 1);

    maintain::reembed(&conn, &VecSpec::of(&embedder), "").expect("reembed");
    assert_eq!(
        edge_count(&conn),
        1,
        "a re-embed leaves the link table alone"
    );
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
    let _b = store::add(&conn, &memory("b", "beta", &[]))
        .expect("write")
        .0;

    conn.execute_batch(
        "DROP TABLE IF EXISTS memory_chunk_vec;
         DELETE FROM memory_chunk;
         DROP TABLE IF EXISTS memory_vec;
         CREATE VIRTUAL TABLE memory_vec USING vec0(
           memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);
         INSERT INTO memory_vec(memory_id, embedding) VALUES
           (1, X'0000803F000000000000000000000000'),
           (2, X'0000803F000000000000000000000000');",
    )
    .expect("legacy shape");

    vec::ensure(&conn, 4).expect("first ensure migrates");
    assert_eq!(vec::chunk_count(&conn).expect("count"), 2);
    conn.execute_batch(
        "CREATE VIRTUAL TABLE memory_vec USING vec0(
           memory_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine);
         INSERT INTO memory_vec(memory_id, embedding) VALUES (1, X'0000803F000000000000000000000000');",
    )
    .expect("re-create the legacy table with an already-copied id");

    let done = vec::ensure(&conn, 4);
    assert!(done.is_ok(), "a half-copied index must complete: {done:?}");
    assert_eq!(
        vec::chunk_count(&conn).expect("count"),
        2,
        "no duplicates, no loss"
    );
    assert!(
        vec::chunk_vector(&conn, a * vec::CHUNK_STRIDE)
            .unwrap()
            .is_some()
    );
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
            "DELETE FROM memory_chunk_vec;
             DELETE FROM memory_chunk;
             DROP TABLE IF EXISTS memory_vec;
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
        vec::chunk_count(&conn).expect("count"),
        1,
        "the index exists and holds the vector"
    );
    assert!(
        vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
            .expect("get")
            .is_some(),
        "under the memory's id, migrated, with no write to trigger it"
    );
    let key: String = conn
        .query_row(
            "SELECT key FROM memory_chunk_vec WHERE vector_id = ?1",
            params![id * vec::CHUNK_STRIDE],
            |r| r.get(0),
        )
        .expect("key");
    assert_eq!(key, "a", "and knows which document it belongs to");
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
fn deleting_a_document_removes_its_chunks_and_writes_no_tombstone() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    let (id, _) = store::add(
        &conn,
        &memory("buried", "the velero restore rehearsal notes", &[]),
    )
    .expect("write");
    common::settle(&conn, &embedder);
    assert_eq!(vec::chunk_count(&conn).expect("live"), 1);

    assert!(store::delete(&conn, &Key::new("buried").unwrap(), None).expect("delete"));

    assert_eq!(
        vec::chunk_count(&conn).expect("live"),
        0,
        "gone from the live index"
    );
    assert!(
        vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
            .expect("get")
            .is_none(),
        "no vector for the deleted id"
    );
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('document_vec', 'document_vec_deleted')",
            [],
            |r| r.get(0),
        )
        .expect("lookup");
    assert_eq!(tables, 0, "no document_vec/tombstone tables exist");
}

#[test]
fn a_model_or_instruction_change_purges_and_requeues_every_document() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha beta", &[]);
    add(&conn, &embedder, "b", "gamma delta", &[]);
    maintain::reembed(&conn, &VecSpec::of(&embedder), "old instruction").unwrap();
    common::settle(&conn, &embedder);
    assert_eq!(vec::chunk_count(&conn).unwrap(), 2);

    let cfg = ellmephant::config::Config {
        model: "intfloat/multilingual-e5-base".to_string(),
        dim: 8,
        instruction: "new instruction".to_string(),
        ..Default::default()
    };
    let report = maintain::reembed_on_spec_change(&conn, &cfg)
        .expect("rebuild")
        .expect("stale");
    assert!(!report.rebuilt, "same dimension keeps the table shape");
    assert_eq!(report.queued, 2);
    assert_eq!(
        vec::chunk_count(&conn).unwrap(),
        0,
        "old-model vectors are gone"
    );
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 2);
    assert_eq!(
        meta(&conn, "model").as_deref(),
        Some("intfloat/multilingual-e5-base")
    );
    assert_eq!(
        meta(&conn, "instruction").as_deref(),
        Some("new instruction")
    );
    assert!(!vec::projection_stale(&conn).unwrap());

    let again = maintain::reembed_on_spec_change(&conn, &cfg).unwrap();
    assert!(again.is_none(), "a second open is a no-op");
}

#[test]
fn a_dimension_change_recreates_the_tables_and_short_term_vectors() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let small = HashEmbedder::new(8);
    add(&conn, &small, "a", "alpha beta", &[]);
    maintain::reembed(&conn, &VecSpec::of(&small), "instruction").unwrap();
    common::settle(&conn, &small);
    let short = insert_short_term(&conn, "gateway is a pod");
    assert!(short_term_vec::encode_one(&conn, &small, short).unwrap());

    let wide = HashEmbedder::new(16);
    let cfg = ellmephant::config::Config {
        model: wide.model_id().to_string(),
        dim: 16,
        instruction: "instruction".to_string(),
        ..Default::default()
    };
    let report = maintain::reembed_on_spec_change(&conn, &cfg)
        .expect("rebuild")
        .expect("stale");
    assert!(report.rebuilt);
    assert_eq!(vec::stored_dim(&conn).unwrap(), Some(16));
    assert_eq!(short_term_vec::count(&conn).unwrap(), 0);
    assert!(short_term_encoded_at(&conn, short).is_none());
    assert!(short_term_vec::encode_one(&conn, &wide, short).unwrap());
    let report = maintain::reembed_on_spec_change(&conn, &cfg).unwrap();
    assert!(report.is_none(), "now current");
}

#[test]
fn a_spec_change_over_budget_is_refused_without_purging() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha", &[]);
    maintain::reembed(&conn, &VecSpec::of(&embedder), "old").unwrap();
    common::settle(&conn, &embedder);

    let cfg = ellmephant::config::Config {
        model: "intfloat/multilingual-e5-base".to_string(),
        dim: 8,
        rebuild_max_documents: 0,
        ..Default::default()
    };
    assert!(
        maintain::reembed_on_spec_change(&conn, &cfg)
            .unwrap()
            .is_none(),
        "same-dim refusal keeps the store serving"
    );
    assert_eq!(vec::chunk_count(&conn).unwrap(), 1, "vectors are untouched");
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 0);
    assert_eq!(meta(&conn, "model").as_deref(), Some(embedder.model_id()));
    assert!(
        vec::projection_stale(&conn).unwrap(),
        "the refused index is marked stale"
    );
    let record = meta(&conn, maintain::REBUILD).unwrap();
    assert!(record.starts_with("REFUSED"), "{record}");
    assert!(record.contains("reason=spec"), "{record}");
}

#[test]
fn a_dimension_change_over_budget_refuses_to_start_without_purging() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha", &[]);
    maintain::reembed(&conn, &VecSpec::of(&embedder), "old").unwrap();
    common::settle(&conn, &embedder);

    let cfg = ellmephant::config::Config {
        model: "intfloat/multilingual-e5-base".to_string(),
        dim: 768,
        rebuild_max_documents: 0,
        ..Default::default()
    };
    let err = maintain::reembed_on_spec_change(&conn, &cfg).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("REFUSES TO START"), "{msg}");
    assert!(msg.contains("CrashLoopBackOff"), "{msg}");
    assert_eq!(vec::chunk_count(&conn).unwrap(), 1, "vectors are untouched");
    assert_eq!(vec::stored_dim(&conn).unwrap(), Some(8));
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 0);
    assert_eq!(meta(&conn, "model").as_deref(), Some(embedder.model_id()));
}

#[test]
fn a_bad_embedder_config_does_not_purge_the_index() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(8);
    add(&conn, &embedder, "a", "alpha", &[]);
    maintain::reembed(&conn, &VecSpec::of(&embedder), "old").unwrap();
    common::settle(&conn, &embedder);
    drop(conn);

    let cfg = ellmephant::config::Config {
        model: "intfloat/multilingual-e5-base".to_string(),
        dim: 8,
        offline: true,
        ..Default::default()
    };
    let spec = ellmephant::model::Spec::from_config(&cfg, &paths);
    assert!(
        ellmephant::store::session::Session::open(paths.clone(), cfg, spec).is_err(),
        "an unloadable embedder must fail before any purge"
    );
    let conn = db::open(&paths).expect("open");
    assert_eq!(vec::chunk_count(&conn).unwrap(), 1, "vectors are untouched");
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 0);
    assert_eq!(meta(&conn, "model").as_deref(), Some(embedder.model_id()));
}

#[test]
fn a_fresh_store_records_the_embedder_without_queueing() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let cfg = ellmephant::config::Config {
        model: "intfloat/multilingual-e5-base".to_string(),
        dim: 768,
        instruction: "instruction".to_string(),
        ..Default::default()
    };
    assert!(
        maintain::reembed_on_spec_change(&conn, &cfg)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        meta(&conn, "model").as_deref(),
        Some("intfloat/multilingual-e5-base")
    );
    assert_eq!(meta(&conn, "instruction").as_deref(), Some("instruction"));
    assert_eq!(ellmephant::store::encode::pending(&conn).unwrap(), 0);
}

#[test]
fn deleting_chunks_twice_is_safe() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let _spec = VecSpec::of(&embedder);
    let (id, _) = store::add(&conn, &memory("gone", "half deleted", &[])).expect("write");
    common::settle(&conn, &embedder);
    assert!(
        vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
            .unwrap()
            .is_some()
    );

    common::in_tx(&conn, |tx| vec::delete_chunks(tx, id)).expect("first delete");
    common::in_tx(&conn, |tx| vec::delete_chunks(tx, id))
        .expect("a half-deleted row must still be deletable");
    assert!(
        vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
            .expect("get")
            .is_none(),
        "and it is gone now"
    );
    assert_eq!(vec::chunk_count(&conn).unwrap(), 0);
}

#[path = "expiry.rs"]
mod expiry;
#[path = "garbage.rs"]
mod garbage;
#[path = "health.rs"]
mod health;
#[path = "protected.rs"]
mod protected;
#[path = "stats.rs"]
mod stats;
#[path = "style.rs"]
mod style;
#[path = "tags_audit.rs"]
mod tags_audit;
