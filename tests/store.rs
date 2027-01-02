mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{count, temp_store};
use ellmephant::Result;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder};
use ellmephant::index::vec;
use ellmephant::store::{self, Memory};
use rusqlite::params;

const DIM: usize = 8;

struct CountingEmbedder {
    inner: HashEmbedder,
    calls: AtomicUsize,
}

impl CountingEmbedder {
    fn new() -> Self {
        Self {
            inner: HashEmbedder::new(DIM),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for CountingEmbedder {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.embed(texts)
    }
}

fn memory(key: &str, title: &str, body: &str, tags: &[&str]) -> Memory {
    Memory {
        key: if key.is_empty() {
            ellmephant::names::Key::default()
        } else {
            TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap()
        },
        title: title.to_string(),
        body: body.to_string(),
        source: Some("tests/store.rs".to_string()),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn add_writes_row_one_vector_tags_and_no_prose_links() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();

    let (id, _) = common::add_now(
        &conn,
        &embedder,
        &memory(
            "anchor",
            "Anchor",
            "the quick brown fox sees [[ghost]]",
            &["K8s", "infra"],
        ),
    )
    .expect("add");

    let got = store::get(&conn, "anchor").unwrap().expect("row");
    assert_eq!(got.id, Some(id));
    assert_eq!(got.tags, vec!["infra".to_string(), "k8s".to_string()]);
    assert!(got.title == "Anchor");

    assert_eq!(vec::chunk_count(&conn).unwrap(), 1);
    assert_eq!(
        vec::chunk_vector(&conn, id * vec::CHUNK_STRIDE)
            .unwrap()
            .unwrap()
            .len(),
        DIM
    );

    let tags: String = conn
        .query_row("SELECT tags FROM memory WHERE id = ?1", params![id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(tags, "infra,k8s");

    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory_link"),
        0,
        "authoring [[ghost]] prose creates no edge; links are judged edges"
    );
    assert_eq!(got.body, "the quick brown fox sees ghost");
}

#[test]
fn identical_readd_does_not_re_embed() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();

    let m = memory("note", "Note", "same words here", &["k8s"]);
    let (first, _) = common::add_now(&conn, &embedder, &m).expect("add");
    assert_eq!(embedder.calls(), 1, "first add embeds the document");
    let vector_before = vec::chunk_vector(&conn, first * vec::CHUNK_STRIDE).unwrap();

    let (again, _) = common::add_now(&conn, &embedder, &m).expect("re-add");
    assert_eq!(again, first, "same key => same row");
    assert_eq!(embedder.calls(), 1, "unchanged row must not re-embed");
    assert_eq!(
        vec::chunk_vector(&conn, first * vec::CHUNK_STRIDE).unwrap(),
        vector_before
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 1);
}

#[test]
fn changed_body_reembeds_the_document() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();

    let (first, _) =
        common::add_now(&conn, &embedder, &memory("note", "Note", "alpha", &[])).expect("add");
    let vector_before = vec::chunk_vector(&conn, first * vec::CHUNK_STRIDE)
        .unwrap()
        .unwrap();
    assert_eq!(embedder.calls(), 1);

    let (second, _) = common::add_now(&conn, &embedder, &memory("note", "Note", "beta gamma", &[]))
        .expect("update");
    assert_eq!(second, first, "upsert keeps the row id");
    assert_eq!(embedder.calls(), 2, "a changed document re-embeds");
    assert_ne!(
        vec::chunk_vector(&conn, first * vec::CHUNK_STRIDE)
            .unwrap()
            .unwrap(),
        vector_before
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 1);
}

#[test]
fn delete_removes_row_and_every_derived_index() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();

    common::add_now(
        &conn,
        &embedder,
        &memory("anchor", "Anchor", "lonely word [[ghost]]", &["k8s"]),
    )
    .expect("add");

    assert!(
        store::delete(&conn, &ellmephant::names::Key::new("anchor").unwrap(), None).unwrap(),
        "row existed"
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 0);
    assert_eq!(vec::chunk_count(&conn).unwrap(), 0, "vector gone");
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_link"), 0);

    assert!(
        !store::delete(&conn, &ellmephant::names::Key::new("anchor").unwrap(), None).unwrap(),
        "second delete is a no-op"
    );
}

#[test]
fn auto_key_gets_a_collision_suffix() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();

    let mut auto = memory("", "", "", &[]);
    auto.title = "GitOps registry".into();

    common::add_now(&conn, &embedder, &auto).unwrap();
    common::add_now(&conn, &embedder, &auto).unwrap();

    let keys: Vec<String> = conn
        .prepare("SELECT key FROM memory ORDER BY key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(keys, vec!["gitops-registry", "gitops-registry-2"]);
}

#[test]
fn summaries_carry_key_title_and_tags_without_bodies() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();
    common::add_now(&conn, &embedder, &memory("a", "A", "body a", &["k8s"])).unwrap();
    common::add_now(&conn, &embedder, &memory("b", "B", "body b", &["db"])).unwrap();

    let all = store::summaries(&conn).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].key, "a");
    assert_eq!(all[0].tags, vec!["k8s".to_string()]);

    let json = serde_json::to_string(&all).unwrap();
    assert!(
        !json.contains("\"body\""),
        "summaries must not carry bodies"
    );
}

#[test]
fn get_missing_is_none() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    assert!(store::get(&conn, "nope").unwrap().is_none());
}

#[test]
fn visit_and_useful_counters_bump_by_key() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();
    common::add_now(&conn, &embedder, &memory("a", "A", "body a", &["k8s"])).unwrap();

    let got = store::get(&conn, "a").unwrap().unwrap();
    assert_eq!((got.visits, got.times_useful), (0, 0));

    assert_eq!(
        store::record_visit(&conn, &ellmephant::names::Key::new("a").unwrap()).unwrap(),
        1
    );
    assert_eq!(
        store::record_visit(&conn, &ellmephant::names::Key::new("a").unwrap()).unwrap(),
        2
    );
    assert_eq!(
        store::record_useful(&conn, &ellmephant::names::Key::new("a").unwrap()).unwrap(),
        1
    );

    let got = store::get(&conn, "a").unwrap().unwrap();
    assert_eq!((got.visits, got.times_useful), (2, 1));

    assert!(store::record_visit(&conn, &ellmephant::names::Key::new("ghost").unwrap()).is_err());
    assert!(store::record_useful(&conn, &ellmephant::names::Key::new("ghost").unwrap()).is_err());
}

#[test]
fn record_useful_many_sweeps_known_keys_and_reports_the_rest() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();
    common::add_now(&conn, &embedder, &memory("a", "A", "body a", &["k8s"])).unwrap();
    common::add_now(&conn, &embedder, &memory("b", "B", "body b", &["k8s"])).unwrap();

    let k = |name: &str| ellmephant::names::Key::new(name).unwrap();
    let keys = vec![k("a"), k("ghost"), k("b")];
    let (upvoted, missing) = store::record_useful_many(&conn, &keys).unwrap();

    assert_eq!(upvoted, vec![(k("a"), 1), (k("b"), 1)]);
    assert_eq!(missing, vec![k("ghost")]);

    let again = vec![k("a")];
    let (upvoted, missing) = store::record_useful_many(&conn, &again).unwrap();
    assert_eq!(upvoted, vec![(k("a"), 2)]);
    assert!(missing.is_empty());
}

#[test]
fn upsert_preserves_counters() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = CountingEmbedder::new();
    common::add_now(&conn, &embedder, &memory("a", "A", "body a", &["k8s"])).unwrap();
    store::record_visit(&conn, &ellmephant::names::Key::new("a").unwrap()).unwrap();
    store::record_useful(&conn, &ellmephant::names::Key::new("a").unwrap()).unwrap();

    common::add_now(&conn, &embedder, &memory("a", "A2", "body a2", &["k8s"])).unwrap();
    let got = store::get(&conn, "a").unwrap().unwrap();
    assert_eq!(got.title, "A2");
    assert_eq!((got.visits, got.times_useful), (1, 1));
}

#[path = "append.rs"]
mod append;
#[path = "fold.rs"]
mod fold;
#[path = "forget.rs"]
mod forget;
#[path = "from_record.rs"]
mod from_record;
#[path = "links.rs"]
mod links;
#[path = "memory_diff.rs"]
mod memory_diff;
#[path = "merge.rs"]
mod merge;
#[path = "occurrence_key.rs"]
mod occurrence_key;
#[path = "provenance.rs"]
mod provenance;
#[path = "rename.rs"]
mod rename;
#[path = "shape.rs"]
mod shape;
#[path = "snapshot.rs"]
mod snapshot;
#[path = "version_cas.rs"]
mod version_cas;
#[path = "versions.rs"]
mod versions;
