use crate::common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder};
use ellmephant::search::{self, Query};
use ellmephant::store::Memory;

struct Chunker {
    inner: HashEmbedder,
}

impl Embedder for Chunker {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn embed(&self, texts: &[String]) -> ellmephant::Result<Vec<Vec<f32>>> {
        self.inner.embed(texts)
    }

    fn chunk_document(
        &self,
        key: &str,
        title: &str,
        body: &str,
    ) -> ellmephant::Result<Vec<String>> {
        let header = format!("{key}\n{title}\n");
        Ok(body
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| format!("{header}{line}"))
            .collect())
    }
}

fn mem(key: &str, body: &str) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

fn q(text: &str, k: usize) -> Query {
    Query {
        text: Some(text.to_string()),
        semantic_only: true,
        k,
        ..Query::default()
    }
}

#[test]
fn a_multi_chunk_row_stores_one_vector_per_chunk_and_collapses_to_the_memory() {
    let (_d, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = Chunker {
        inner: HashEmbedder::new(32),
    };
    let (id, _) = common::add_now(
        &conn,
        &embedder,
        &mem(
            "long-row",
            "first section alpha\nsecond section beta\nthird section gamma",
        ),
    )
    .expect("add");

    let chunks: i64 = common::count(
        &conn,
        "SELECT count(*) FROM memory_chunk WHERE memory_id = 1",
    );
    assert_eq!(chunks, 3, "three lines become three chunks");
    let mapped: i64 = common::count(
        &conn,
        "SELECT count(DISTINCT memory_id) FROM memory_chunk WHERE memory_id = 1",
    );
    assert_eq!(mapped, 1);

    let bundle = search::run(&conn, Some(&embedder), &q("gamma later section", 5)).expect("search");
    assert!(
        bundle.hits.iter().any(|h| h.key == "long-row"),
        "the collapsed memory is returned: {:?}",
        bundle.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    let _ = id;
}

#[test]
fn deleting_a_memory_removes_its_chunks() {
    let (_d, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = Chunker {
        inner: HashEmbedder::new(32),
    };
    common::add_now(&conn, &embedder, &mem("gone", "alpha one\nbeta two")).expect("add");
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_chunk"), 2);
    let key: ellmephant::names::Key = "gone".try_into().unwrap();
    ellmephant::store::delete(&conn, &key, None).expect("delete");
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_chunk"), 0);
}

#[test]
fn re_encoding_replaces_the_old_chunk_set() {
    let (_d, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = Chunker {
        inner: HashEmbedder::new(32),
    };
    common::add_now(&conn, &embedder, &mem("edit", "one thing\ntwo things")).expect("add");
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_chunk"), 2);
    let key: ellmephant::names::Key = "edit".try_into().unwrap();
    common::merge_now(
        &conn,
        &embedder,
        &ellmephant::store::Patch {
            key: Some(key.clone()),
            body: Some("only one line now".into()),
            ..Default::default()
        },
    )
    .expect("merge");
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_chunk"), 1);
    let old_ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT vector_id FROM memory_chunk WHERE memory_id = 1")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<i64>, _>>()
            .unwrap()
    };
    assert_eq!(old_ids.len(), 1);
    assert_eq!(
        old_ids[0] % ellmephant::index::vec::CHUNK_STRIDE,
        0,
        "the surviving chunk is index 0"
    );
}
