use crate::common;
use ellmephant::names::Key;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Pen;
use ellmephant::store::{self, Memory, links, stats};

const DIM: usize = 8;

fn memory(key: &str, body: &str, tags: &[&str]) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: format!("Title {key}"),
        body: body.to_string(),
        source: Some("tests/stats.rs".to_string()),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn digest_counts_spread_tags_and_links() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(
        &conn,
        &embedder,
        &memory("a", "links to b", &["k8s", "infra"]),
    )
    .expect("add a");
    common::add_now(&conn, &embedder, &memory("b", "plain body", &["k8s"])).expect("add b");
    common::add_now(&conn, &embedder, &memory("c", "orphan body", &[])).expect("add c");
    links::relate(
        &conn,
        &Key::new("a").unwrap(),
        &Key::new("b").unwrap(),
        "extends",
        &Pen::new("tester").unwrap(),
    )
    .expect("relate");

    let s = stats::compute(&conn).expect("stats");

    assert_eq!(s.memories, 3);
    assert_eq!(s.body_min, "plain body".len() as i64);
    assert_eq!(s.body_max, "orphan body".len() as i64);
    assert_eq!(s.with_source, 3);
    assert_eq!(s.tagged, 2);
    assert!(
        s.db_bytes > 0,
        "the digest sizes the store file itself, so the field never reads as an empty database"
    );

    assert_eq!(s.distinct_tags, 2);
    assert_eq!(s.tag_assignments, 3);
    assert_eq!(s.singleton_tags, 1, "infra is used once");
    assert_eq!(s.top_tags.first(), Some(&("k8s".to_string(), 2)));
    assert!(
        s.all_tags.is_empty(),
        "the digest stays lean: the full vocabulary is asked for, not assumed"
    );
    assert!((s.avg_tags_per_memory() - 1.0).abs() < 1e-9);
    assert!((s.avg_memories_per_tag() - 1.5).abs() < 1e-9);

    assert_eq!(s.edges, 1);
    assert_eq!(s.legacy_edges, 0);
    assert_eq!(s.judged_edges, 1);
    assert_eq!(s.orphans, 1);
    assert_eq!(s.linked, 2);

    assert_eq!(s.link_components, 1);
    assert_eq!(s.largest_component, 2);

    assert_eq!(s.untagged, 1);

    assert_eq!(s.visits_total, 0);
    assert_eq!(s.useful_total, 0);
    assert!(s.top_useful.is_empty());

    assert!(stats::disk_bytes(&paths.db()) > 0);
}

#[test]
fn the_digest_carries_the_encode_queue() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let _spec = ellmephant::embed::VecSpec::of(&embedder);

    store::add(&conn, &memory("queued", "owed a vector", &["k8s"])).expect("add");
    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.encode_pending, 1, "the write scheduled its document");
    assert_eq!(s.encode_failed, 0, "and nothing has failed");
    assert!(
        s.encode_oldest_s.is_some(),
        "a document that is waiting has an age — this is the number that shows a stalled worker"
    );

    let processed = ellmephant::store::encode::drain(&conn, &embedder, 10).expect("drain");
    assert_eq!(processed, 1);
    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.encode_pending, 0);
    assert_eq!(s.encode_failed, 0);
    assert_eq!(
        s.encode_oldest_s, None,
        "nothing queued, so nothing is waiting"
    );
}

#[test]
fn an_empty_store_is_all_zeroes_not_a_panic() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");

    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.memories, 0);
    assert_eq!(s.distinct_tags, 0);
    assert_eq!(s.orphans, 0);
    assert_eq!(s.oldest, None);
    assert_eq!(s.newest, None);
    assert_eq!(s.avg_body_chars(), 0.0);
    assert!(s.top_tags.is_empty());
}

#[test]
fn telemetry_totals_and_top_useful() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("a", "body a", &["k8s"])).expect("add a");
    common::add_now(&conn, &embedder, &memory("b", "body b", &["k8s"])).expect("add b");

    store::record_visit(&conn, &Key::new("a").unwrap()).unwrap();
    store::record_visit(&conn, &Key::new("a").unwrap()).unwrap();
    store::record_visit(&conn, &Key::new("b").unwrap()).unwrap();
    store::record_useful(&conn, &Key::new("b").unwrap()).unwrap();
    store::record_useful(&conn, &Key::new("b").unwrap()).unwrap();
    store::record_useful(&conn, &Key::new("a").unwrap()).unwrap();

    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.visits_total, 3);
    assert_eq!(s.useful_total, 3);
    assert_eq!(s.top_useful.first(), Some(&("b".to_string(), 2)));
}

#[test]
fn unvoted_hot_surfaces_read_but_never_marked_useful() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("hot", "hot body", &["k8s"])).expect("add hot");
    common::add_now(&conn, &embedder, &memory("cold", "cold body", &["k8s"])).expect("add cold");
    common::add_now(&conn, &embedder, &memory("voted", "voted body", &["k8s"])).expect("add voted");

    for _ in 0..3 {
        store::record_visit(&conn, &Key::new("hot").unwrap()).unwrap();
    }
    store::record_visit(&conn, &Key::new("cold").unwrap()).unwrap();
    store::record_visit(&conn, &Key::new("voted").unwrap()).unwrap();
    store::record_visit(&conn, &Key::new("voted").unwrap()).unwrap();
    store::record_useful(&conn, &Key::new("voted").unwrap()).unwrap();

    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.unvoted_hot, vec![("hot".to_string(), 3)]);
    assert_eq!(s.useful_total, 1);
}

#[test]
fn vocabulary_is_the_whole_tag_set_count_desc_then_name() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    common::add_now(&conn, &embedder, &memory("a", "x", &["k8s", "infra"])).expect("a");
    common::add_now(&conn, &embedder, &memory("b", "y", &["k8s"])).expect("b");
    common::add_now(&conn, &embedder, &memory("c", "z", &["gotcha"])).expect("c");

    let vocab = stats::vocabulary(&conn).expect("vocabulary");
    assert_eq!(
        vocab,
        vec![
            ("k8s".to_string(), 2),
            ("gotcha".to_string(), 1),
            ("infra".to_string(), 1),
        ],
        "count-desc then name: the head is bloated, the tail is the sprawl"
    );
}

#[test]
fn top_connected_ranks_undirected_degree_with_parity_distribution() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let tester = Pen::new("tester").unwrap();
    let k = |s: &str| Key::new(s).unwrap();

    for key in ["hub-six", "hub-three", "hub-one", "lonely"] {
        common::add_now(&conn, &embedder, &memory(key, "target", &[])).expect("target");
    }
    for key in ["r01", "r02", "r03", "r04", "r05", "r06"] {
        common::add_now(&conn, &embedder, &memory(key, "ref", &[])).expect("referrer");
    }
    for r in ["r01", "r02", "r03"] {
        links::relate(&conn, &k(r), &k("hub-six"), "extends", &tester).unwrap();
        links::relate(&conn, &k(r), &k("hub-three"), "extends", &tester).unwrap();
    }
    links::relate(&conn, &k("r04"), &k("hub-six"), "extends", &tester).unwrap();
    links::relate(&conn, &k("r04"), &k("hub-one"), "extends", &tester).unwrap();
    links::relate(&conn, &k("r05"), &k("hub-six"), "extends", &tester).unwrap();
    links::relate(&conn, &k("r06"), &k("hub-six"), "extends", &tester).unwrap();

    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.edges, 10);
    assert_eq!(s.judged_edges, 10);
    assert_eq!(s.legacy_edges, 0);
    assert_eq!(
        s.top_connected,
        vec![
            ("hub-six".to_string(), 6),
            ("hub-three".to_string(), 3),
            ("r01".to_string(), 2),
            ("r02".to_string(), 2),
            ("r03".to_string(), 2),
            ("r04".to_string(), 2),
            ("hub-one".to_string(), 1),
            ("r05".to_string(), 1),
            ("r06".to_string(), 1),
        ]
    );
    // Ranked by degree desc then key.
    assert_eq!(s.top_connected[0], ("hub-six".to_string(), 6));
    assert_eq!(s.top_connected[1], ("hub-three".to_string(), 3));
    assert_eq!(s.connected_total, 20, "sum of degrees = 2 * edges");
    assert_eq!(
        s.top_connected.iter().map(|(_, n)| n).sum::<i64>() + s.connected_tail,
        s.connected_total
    );
    assert_eq!(
        s.connected_distribution,
        stats::DegreeDistribution {
            zero: 1,
            one: 3,
            two_to_five: 5,
            six_plus: 1,
        }
    );
    let d = &s.connected_distribution;
    assert_eq!(d.zero + d.one + d.two_to_five + d.six_plus, s.memories);

    for (key, count) in &s.top_connected {
        assert_eq!(
            links::links_of(&conn, key).expect("links").len() as i64,
            *count,
            "memory_get.links agrees for top key {key}"
        );
    }
}

#[test]
fn top_connected_truncates_and_the_tail_completes_degree_parity() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let tester = Pen::new("tester").unwrap();

    for i in 0..12 {
        let key = format!("t{i:02}");
        common::add_now(&conn, &embedder, &memory(&key, "target", &[])).expect("target");
    }
    common::add_now(&conn, &embedder, &memory("cite-all", "ref", &[])).expect("referrer");
    for i in 0..12 {
        links::relate(
            &conn,
            &Key::new("cite-all").unwrap(),
            &Key::new(&format!("t{i:02}")).unwrap(),
            "extends",
            &tester,
        )
        .unwrap();
    }

    let s = stats::compute(&conn).expect("stats");
    assert_eq!(s.edges, 12);
    assert_eq!(s.top_connected.len(), stats::TOP_CONNECTED);
    assert_eq!(s.top_connected[0], ("cite-all".to_string(), 12));
    assert_eq!(
        s.top_connected.iter().map(|(_, n)| n).sum::<i64>() + s.connected_tail,
        s.connected_total
    );
    assert_eq!(s.connected_total, 24);
    assert_eq!(s.connected_tail, 3, "the three targets below the cut");
    assert_eq!(s.connected_distribution.zero, 0);
    assert_eq!(s.connected_distribution.one, 12);
    assert_eq!(s.connected_distribution.two_to_five, 0);
    assert_eq!(s.connected_distribution.six_plus, 1);
}
