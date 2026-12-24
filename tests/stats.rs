use ellmephant::names::Key;
mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::audience::Reader;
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
        &memory("a", "links to [[b]] and [[missing]]", &["k8s", "infra"]),
    )
    .expect("add a");
    common::add_now(&conn, &embedder, &memory("b", "plain body", &["k8s"])).expect("add b");
    common::add_now(&conn, &embedder, &memory("c", "orphan body", &[])).expect("add c");

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");

    assert_eq!(s.memories, 3);
    assert_eq!(s.body_min, "plain body".len() as i64);
    assert_eq!(s.body_max, "links to [[b]] and [[missing]]".len() as i64);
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

    assert_eq!(s.edges, 2);
    assert_eq!(s.dangling, 1);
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
fn the_digest_keeps_the_encode_queue_and_drops_short_term_metrics() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
    let wire = serde_json::to_value(&s).expect("stats json");
    for present in ["encode_pending", "encode_failed", "encode_oldest_s"] {
        assert!(wire.get(present).is_some(), "missing {present}: {wire}");
    }
    for retired in ["short_term_pending", "short_term_oldest_unencoded_age_s"] {
        assert!(
            wire.get(retired).is_none(),
            "retired short-term metric {retired} still present: {wire}"
        );
    }
}

#[test]
fn the_digest_carries_the_encode_queue() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let _spec = ellmephant::embed::VecSpec::of(&embedder);

    store::add(&conn, &memory("queued", "owed a vector", &["k8s"])).expect("add");
    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
    assert_eq!(s.encode_pending, 1, "the write scheduled its document");
    assert_eq!(s.encode_failed, 0, "and nothing has failed");
    assert!(
        s.encode_oldest_s.is_some(),
        "a document that is waiting has an age — this is the number that shows a stalled worker"
    );

    let processed = ellmephant::store::encode::drain(&conn, &embedder, 10).expect("drain");
    assert_eq!(processed, 1);
    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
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

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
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

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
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

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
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

    let vocab = stats::vocabulary(&conn, &Reader::everything()).expect("vocabulary");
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
fn top_cited_ranks_inbound_links_with_parity_distribution_and_backlinks() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    for key in ["hub-six", "hub-three", "hub-one", "lonely"] {
        common::add_now(&conn, &embedder, &memory(key, "target", &[])).expect("target");
    }
    for (key, body) in [
        ("r01", "[[hub-six]] [[hub-three]]"),
        ("r02", "[[hub-six]] [[hub-three]]"),
        ("r03", "[[hub-six]] [[hub-three]]"),
        ("r04", "[[hub-six]] [[hub-one]]"),
        ("r05", "[[hub-six]]"),
        ("r06", "[[hub-six]]"),
    ] {
        common::add_now(&conn, &embedder, &memory(key, body, &[])).expect("referrer");
    }

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
    assert_eq!(s.edges, 10);
    assert_eq!(
        s.top_cited,
        vec![
            ("hub-six".to_string(), 6),
            ("hub-three".to_string(), 3),
            ("hub-one".to_string(), 1),
        ],
        "ranked by inbound count, then key; rows with no inbound links are absent"
    );
    assert_eq!(s.cited_total, 10, "total inbound count beside the ranking");
    assert_eq!(s.cited_tail, 0, "all cited rows fit inside the top 10");
    assert_eq!(s.cited_unresolved, 0);
    assert_eq!(
        s.top_cited.iter().map(|(_, n)| n).sum::<i64>() + s.cited_tail,
        s.cited_total
    );
    assert_eq!(s.cited_total + s.cited_unresolved, s.edges);
    assert_eq!(
        s.cited_distribution,
        stats::CitedDistribution {
            zero: 7,
            one: 1,
            two_to_five: 1,
            six_plus: 1,
        }
    );
    let d = &s.cited_distribution;
    assert_eq!(d.zero + d.one + d.two_to_five + d.six_plus, s.memories);

    for (key, count) in s.top_cited.iter().take(3) {
        assert_eq!(
            links::backlinks(&conn, key, &Reader::everything())
                .expect("backlinks")
                .len() as i64,
            *count,
            "memory_backlinks agrees for top key {key}"
        );
    }
}

#[test]
fn top_cited_truncates_and_the_tail_completes_edge_parity() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    for i in 0..12 {
        let key = format!("t{i:02}");
        common::add_now(&conn, &embedder, &memory(&key, "target", &[])).expect("target");
    }
    let refs: String = (0..12)
        .map(|i| format!("[[t{i:02}]]"))
        .chain(std::iter::once("[[ghost]]".to_string()))
        .collect::<Vec<_>>()
        .join(" ");
    common::add_now(&conn, &embedder, &memory("cite-all", &refs, &[])).expect("referrer");

    let s = stats::compute(&conn, &Reader::everything()).expect("stats");
    assert_eq!(s.edges, 13);
    assert_eq!(s.top_cited.len(), stats::TOP_CITED);
    assert_eq!(
        s.top_cited.iter().map(|(_, n)| n).sum::<i64>(),
        10,
        "ten cited rows in the head"
    );
    assert_eq!(s.cited_total, 12);
    assert_eq!(s.cited_tail, 2, "the two cited rows below the cut");
    assert_eq!(s.cited_unresolved, 1, "the missing [[ghost]] edge is named");
    assert_eq!(
        s.top_cited.iter().map(|(_, n)| n).sum::<i64>() + s.cited_tail,
        s.cited_total
    );
    assert_eq!(s.cited_total + s.cited_unresolved, s.edges);
    assert_eq!(s.cited_distribution.zero, 1, "only cite-all has no inbound");
    assert_eq!(s.cited_distribution.one, 12);
    assert_eq!(s.cited_distribution.two_to_five, 0);
    assert_eq!(s.cited_distribution.six_plus, 0);
}

#[test]
fn top_cited_is_reader_scoped_and_hidden_targets_are_unresolved_gap() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    let _spec = ellmephant::embed::VecSpec::of(&embedder);
    conn.execute("INSERT INTO pen (name, kind) VALUES ('stet', 'self')", [])
        .expect("pen");
    let mut private_target = memory("secret-target", "private target", &[]);
    private_target.audience = ellmephant::names::Audience::new("pen:stet").unwrap();
    private_target.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    private_target.owner = Some(ellmephant::names::Pen::new("stet").unwrap());
    let mut private_ref = memory("secret-ref", "[[target]]", &[]);
    private_ref.audience = ellmephant::names::Audience::new("pen:stet").unwrap();
    private_ref.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    private_ref.owner = Some(ellmephant::names::Pen::new("stet").unwrap());
    common::add_now(&conn, &embedder, &memory("target", "public target", &[])).expect("target");
    common::add_now(&conn, &embedder, &memory("ref", "[[target]]", &[])).expect("ref");
    common::add_now(
        &conn,
        &embedder,
        &memory("points-secret", "[[secret-target]]", &[]),
    )
    .expect("points-secret");
    common::add_now(&conn, &embedder, &private_target).expect("secret-target");
    common::add_now(&conn, &embedder, &private_ref).expect("secret-ref");
    common::add_now(
        &conn,
        &embedder,
        &memory("points-missing", "[[ghost]]", &[]),
    )
    .expect("points-missing");

    let all = stats::compute(&conn, &Reader::everything()).expect("stats everything");
    assert_eq!(all.edges, 4);
    assert_eq!(
        all.top_cited,
        vec![("target".to_string(), 2), ("secret-target".to_string(), 1)]
    );
    assert_eq!(all.cited_total, 3);
    assert_eq!(all.cited_unresolved, 1, "only [[ghost]] is unresolved");
    assert_eq!(all.cited_total + all.cited_unresolved, all.edges);

    let anon = stats::compute(&conn, &Reader::anonymous()).expect("stats anonymous");
    assert_eq!(anon.memories, 4, "private rows are absent");
    assert_eq!(anon.edges, 3, "the private referrer's edge is absent");
    assert_eq!(anon.top_cited, vec![("target".to_string(), 1)]);
    assert_eq!(anon.cited_total, 1);
    assert_eq!(
        anon.cited_unresolved, 2,
        "the hidden target and the missing target are both named"
    );
    assert_eq!(anon.cited_total + anon.cited_unresolved, anon.edges);
    assert_eq!(anon.cited_distribution.zero, 3);
    assert_eq!(anon.cited_distribution.one, 1);
    assert_eq!(
        links::backlinks(&conn, "target", &Reader::anonymous())
            .expect("backlinks")
            .len(),
        1
    );
}

#[test]
fn private_rows_lower_visible_counts_and_expose_paired_totals() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .expect("pen");

    common::add_now(
        &conn,
        &embedder,
        &memory("public-note", "public body", &["shared"]),
    )
    .expect("public");
    let mut private = memory("stets-private", "private body", &["shared", "secret"]);
    private.audience = ellmephant::names::Audience::new("pen:stet").unwrap();
    private.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    private.owner = Some(ellmephant::names::Pen::new("stet").unwrap());
    common::add_now(&conn, &embedder, &private).expect("private");
    store::record_visit(
        &conn,
        &ellmephant::names::Key::new("stets-private").unwrap(),
    )
    .unwrap();
    store::record_useful(
        &conn,
        &ellmephant::names::Key::new("stets-private").unwrap(),
    )
    .unwrap();
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(ellmephant::names::Key::new("stets-private").unwrap()),
            body: Some("private body revised".into()),
            acted_by: Some(ellmephant::names::Pen::new("stet").unwrap()),
            ..Default::default()
        },
    )
    .expect("version");

    let anon = stats::compute(&conn, &Reader::anonymous()).expect("anonymous");
    assert_eq!(anon.memories, 1);
    assert_eq!(anon.memories_total, Some(2));
    assert_eq!(anon.tagged, 1);
    assert_eq!(anon.tagged_total, Some(2));
    assert_eq!(anon.untagged_total, None);
    assert_eq!(anon.distinct_tags, 1);
    assert_eq!(anon.distinct_tags_total, Some(2));
    assert_eq!(anon.tag_assignments, 1);
    assert_eq!(anon.tag_assignments_total, Some(3));
    assert_eq!(anon.singleton_tags, 1);
    assert_eq!(anon.singleton_tags_total, None);
    assert_eq!(anon.top_tags_total, Some(vec![("shared".to_string(), 2)]));
    assert_eq!(anon.visits_total, 0);
    assert_eq!(anon.visits_total_total, Some(1));
    assert_eq!(anon.useful_total, 0);
    assert_eq!(anon.useful_total_total, Some(1));
    assert_eq!(anon.versions, 0);
    assert_eq!(anon.versions_total, Some(1));
    assert_eq!(anon.scope.reader, "anonymous");
    assert!(!anon.scope.sees_all);

    let pen = stats::compute(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
    )
    .expect("pen");
    assert_eq!(pen.memories, 1);
    assert_eq!(pen.memories_total, Some(2));
    assert_eq!(pen.scope.reader, "james");
    assert!(!pen.scope.sees_all);

    let estate = stats::compute(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("estate").unwrap()).as_root(),
    )
    .expect("estate");
    assert_eq!(estate.memories, 2);
    assert_eq!(estate.memories_total, None);
    assert_eq!(estate.tagged_total, None);
    assert_eq!(estate.distinct_tags, 2);
    assert_eq!(estate.visits_total, 1);
    assert_eq!(estate.visits_total_total, None);
    assert_eq!(estate.versions, 1);
    assert_eq!(estate.versions_total, None);
    assert_eq!(estate.scope.reader, "estate");
    assert!(estate.scope.sees_all);

    let wire = serde_json::to_value(&anon).expect("json");
    assert_eq!(wire["memories"], 1);
    assert_eq!(wire["memories_total"], 2);
    let estate_wire = serde_json::to_value(&estate).expect("json");
    assert!(estate_wire.get("memories_total").is_none());
}

#[test]
fn a_hidden_referrer_does_not_make_a_visible_target_linked() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .expect("pen");
    common::add_now(&conn, &embedder, &memory("target", "public target", &[])).expect("target");
    let mut hidden = memory("hidden-ref", "[[target]]", &[]);
    hidden.audience = ellmephant::names::Audience::new("pen:stet").unwrap();
    hidden.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    common::add_now(&conn, &embedder, &hidden).expect("hidden");

    let anon = stats::compute(&conn, &Reader::anonymous()).expect("anonymous");
    assert_eq!(anon.memories, 1);
    assert_eq!(anon.edges, 0, "the hidden referrer's edge is absent");
    assert_eq!(anon.orphans, 1, "the visible target has no visible edge");
    assert_eq!(anon.linked, 0);
    assert_eq!(anon.orphans_total, Some(0));

    let estate = stats::compute(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("estate").unwrap()).as_root(),
    )
    .expect("estate");
    assert_eq!(estate.memories, 2);
    assert_eq!(estate.edges, 1);
    assert_eq!(estate.orphans, 0);
    assert_eq!(estate.linked, 2);
}

#[test]
fn linked_minus_woven_is_rows_whose_only_edges_are_not_visible() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .expect("pen");

    common::add_now(&conn, &embedder, &memory("a", "links to [[b]]", &[])).expect("a");
    common::add_now(&conn, &embedder, &memory("b", "plain body", &[])).expect("b");
    common::add_now(&conn, &embedder, &memory("c", "orphan body", &[])).expect("c");
    common::add_now(
        &conn,
        &embedder,
        &memory("d", "links only to [[nowhere]]", &[]),
    )
    .expect("d");

    common::add_now(&conn, &embedder, &memory("e", "links to [[hidden-t]]", &[])).expect("e");
    let mut hidden = memory("hidden-t", "a private target", &[]);
    hidden.audience = ellmephant::names::Audience::new("pen:stet").unwrap();
    hidden.asserted_by = Some(ellmephant::names::Pen::new("stet").unwrap());
    common::add_now(&conn, &embedder, &hidden).expect("hidden");

    let mut expired = memory("expired-t", "an expired target", &[]);
    expired.keep_until = Some("2020-01-01 00:00:00".to_string());
    common::add_now(&conn, &embedder, &expired).expect("expired");
    common::add_now(
        &conn,
        &embedder,
        &memory("f", "links to [[expired-t]]", &[]),
    )
    .expect("f");

    let reader = Reader::anonymous();
    let s = stats::compute(&conn, &reader).expect("stats");
    let h = ellmephant::store::health::compute_seen(&conn, &reader).expect("health");
    let woven_count = ellmephant::store::health::woven_count(&conn, &reader).expect("woven_count");

    assert_eq!(woven_count, 2, "a and b are the both-ends-visible edge");
    assert!(
        (h.woven.expect("woven") - 100.0 * woven_count as f64 / s.memories as f64).abs() < 1e-9,
        "health's percentage is the same woven count over the same visible rows"
    );
    assert_eq!(
        s.orphans, 3,
        "c has no edge; e and f point at a hidden or expired target the reader cannot follow"
    );
    assert_eq!(s.linked, 3, "a, b and d");
    assert_eq!(s.linked, s.memories - s.orphans);
    assert_eq!(s.linked_not_woven, s.linked - woven_count);
    assert_eq!(
        s.linked_not_woven, 1,
        "d: its only edge points at [[nowhere]]"
    );
    assert_eq!(
        s.linked_not_woven_keys,
        vec!["d".to_string()],
        "the finder names exactly the row the count counts"
    );
    assert!(
        s.linked_not_woven_total.is_some(),
        "the total differs: the hidden target row and its edge are rows anonymous cannot see"
    );
    assert!(
        s.linked_definition.contains("MISSING from the store"),
        "stats says what linked counts"
    );
    assert!(s.linked_definition.contains("memory_health.woven"));
    assert!(s.orphans_definition.contains("memory_search(orphans:true)"));
}
