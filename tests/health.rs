use crate::common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::index::vec;
use ellmephant::store::health::{self, LOG_CLASS_PREFIXES, LOG_SHARE_DEFINITION};
use ellmephant::store::{self, Memory};

const DIM: usize = 16;

fn memory(key: &str, body: &str, tags: &[&str]) -> Memory {
    Memory {
        key: ellmephant::names::Key::new(key).unwrap(),
        title: format!("Title {key}"),
        body: body.to_string(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn add(conn: &rusqlite::Connection, embedder: &HashEmbedder, mem: &Memory) -> i64 {
    common::add_now(conn, embedder, mem).expect("add memory").0
}

fn approx(actual: Option<f64>, expected: f64) {
    let actual = actual.expect("a percentage with a non-empty denominator");
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn the_five_numbers_match_the_fixture() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    let log_bodies = [
        "alerts log body",
        "hygiene log body",
        "recess log body",
        "maintenance log body",
        "pr-watch log body",
        "dispatch log body",
        "offsite log body",
        "cluster-watch log body",
    ];
    let log_keys = [
        "alerts-2026-11-01",
        "hygiene-1",
        "recess-1",
        "maintenance-1",
        "pr-watch-1",
        "dispatch-1",
        "offsite-1",
        "cluster-watch-1",
    ];
    let mut ids = Vec::new();
    for (key, body) in log_keys.iter().zip(log_bodies.iter()) {
        let row = memory(key, body, &[]);
        let id = if key.contains("2026-") {
            common::seed_dated_now(&conn, &embedder, &row)
                .expect("seed legacy dated row")
                .0
        } else {
            add(&conn, &embedder, &row)
        };
        ids.push(id);
    }

    let note_src = "see note-dst";
    let note_dst = "target body";
    let src_id = add(&conn, &embedder, &memory("note-src", note_src, &["link"]));
    let dst_id = add(&conn, &embedder, &memory("note-dst", note_dst, &["link"]));
    store::links::relate(
        &conn,
        &ellmephant::names::Key::new("note-src").unwrap(),
        &ellmephant::names::Key::new("note-dst").unwrap(),
        "extends",
        &ellmephant::names::Pen::new("tester").unwrap(),
    )
    .expect("relate");

    let dup_body = "duplicate body";
    let dup_a = add(&conn, &embedder, &memory("dup-a", dup_body, &["dup"]));
    let dup_b = add(&conn, &embedder, &memory("dup-b", dup_body, &[]));

    let all_bodies = [
        log_bodies[0],
        log_bodies[1],
        log_bodies[2],
        log_bodies[3],
        log_bodies[4],
        log_bodies[5],
        log_bodies[6],
        log_bodies[7],
        note_src,
        note_dst,
        dup_body,
        dup_body,
    ];
    let total_chars: i64 = all_bodies.iter().map(|b| b.len() as i64).sum();
    let log_chars: i64 = log_bodies.iter().map(|b| b.len() as i64).sum();
    let rows = all_bodies.len() as i64;

    conn.execute(
        "UPDATE memory SET created = datetime('now', '-40 days') \
          WHERE key IN ('alerts-2026-11-01', 'note-dst')",
        [],
    )
    .expect("age two rows");
    store::record_visit(&conn, &ellmephant::names::Key::new("note-dst").unwrap()).unwrap();
    store::record_visit(&conn, &ellmephant::names::Key::new("note-dst").unwrap()).unwrap();

    common::in_tx(&conn, |tx| {
        for (i, id) in ids.iter().enumerate() {
            let mut v = vec![0.0; DIM];
            v[i + 1] = 1.0;
            vec::upsert_chunks(tx, *id, "memory", "k", &[v.clone()]).unwrap();
        }
        for (id, axis) in [(src_id, 9), (dst_id, 10)] {
            let mut v = vec![0.0; DIM];
            v[axis] = 1.0;
            vec::upsert_chunks(tx, id, "memory", "k", &[v.clone()]).unwrap();
        }
        let mut dup_vector = vec![0.0; DIM];
        dup_vector[0] = 1.0;
        vec::upsert_chunks(tx, dup_a, "memory", "k", &[dup_vector.clone()]).unwrap();
        vec::upsert_chunks(tx, dup_b, "memory", "k", &[dup_vector.clone()]).unwrap();
    });

    let h = health::compute(&conn).expect("health");

    assert_eq!(h.scope, "store");
    assert!(!h.scope_note.is_empty());
    assert_eq!(h.rows, rows);
    assert_eq!(h.body_chars, total_chars);
    assert_eq!(h.log_chars, log_chars);
    approx(h.log_share, log_chars as f64 / total_chars as f64 * 100.0);
    assert_eq!(h.log_share_definition, LOG_SHARE_DEFINITION);

    assert_eq!(h.dup_pairs, None);
    assert_eq!(h.dup_pairs_min_distance, None);
    assert!(
        h.suppressed
            .iter()
            .any(|reason| reason.starts_with("dup_pairs:") && reason.contains("memory_dupes")),
        "suppressed must name `memory_dupes` as the finder: {:?}",
        h.suppressed
    );
    approx(h.woven, 2.0 / rows as f64 * 100.0);
    approx(h.linked_pct, 2.0 / rows as f64 * 100.0);

    assert_eq!(h.cold30_population, 2);
    assert_eq!(h.cold30, Some(50.0));

    assert_eq!(h.tag_distinct, 2);
    assert_eq!(h.tag_singletons, 1);
    assert_eq!(h.rows_untagged, 9);

    assert_eq!(h.edges, 1);
    assert_eq!(h.judged_edges, 1);
    assert_eq!(h.legacy_edges, 0);
    assert!((h.edges_per_row.expect("rows > 0") - 1.0 / rows as f64).abs() < 1e-9);
}

#[test]
fn cold30_is_null_and_suppressed_when_no_row_is_older_than_30_days() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, &memory("fresh", "fresh body", &[]));

    let h = health::compute(&conn).expect("health");
    assert_eq!(h.cold30_population, 0);
    assert!(
        h.cold30.is_none(),
        "a ratio over an empty population is null, not 0: {h:?}"
    );
    let reason = h
        .suppressed
        .iter()
        .find(|r| r.starts_with("cold30:"))
        .unwrap_or_else(|| panic!("cold30 must be named in suppressed: {:?}", h.suppressed));
    assert!(reason.contains("30"), "{reason}");
}

#[test]
fn an_empty_store_suppresses_every_ratio() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");

    let h = health::compute(&conn).expect("health");
    assert_eq!(h.rows, 0);
    assert!(h.log_share.is_none(), "{h:?}");
    assert!(h.woven.is_none(), "{h:?}");
    assert!(h.dup_pairs_min_distance.is_none(), "{h:?}");
    assert!(
        h.edges_per_row.is_none(),
        "an empty ratio is null, not 0: {h:?}"
    );
    assert!(h.cold30.is_none(), "{h:?}");
    for name in [
        "log_share:",
        "woven:",
        "dup_pairs:",
        "edges_per_row:",
        "cold30:",
    ] {
        assert!(
            h.suppressed.iter().any(|reason| reason.starts_with(name)),
            "suppressed must name `{name}`: {:?}",
            h.suppressed
        );
    }
    let wire = serde_json::to_value(&h).unwrap();
    assert!(wire["edges_per_row"].is_null(), "{wire}");
    assert!(wire["dup_pairs"].is_null(), "{wire}");
}

#[test]
fn log_share_uses_exactly_the_eight_prefixes_and_carries_its_definition() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    for prefix in LOG_CLASS_PREFIXES {
        add(
            &conn,
            &embedder,
            &memory(&format!("{prefix}row"), "0123456789", &[]),
        );
    }
    add(
        &conn,
        &embedder,
        &memory("pre-alerts-row", &"x".repeat(100), &[]),
    );
    add(
        &conn,
        &embedder,
        &memory("alert-row", &"y".repeat(100), &[]),
    );
    let upper_id = add(
        &conn,
        &embedder,
        &memory("case-variant", &"u".repeat(100), &[]),
    );
    conn.execute(
        "UPDATE memory SET key = 'ALERTS-upper' WHERE id = ?1",
        [upper_id],
    )
    .expect("raw upper-case key");
    add(&conn, &embedder, &memory("notes", &"z".repeat(50), &[]));

    let h = health::compute(&conn).expect("health");
    assert_eq!(h.log_chars, 80, "eight rows x ten characters");
    assert_eq!(h.body_chars, 80 + 100 + 100 + 100 + 50);
    assert!((h.log_share.unwrap() - (80.0 / 430.0 * 100.0)).abs() < 1e-9);
    assert_eq!(
        LOG_CLASS_PREFIXES,
        &[
            "alerts-",
            "hygiene-",
            "recess-",
            "maintenance-",
            "pr-watch-",
            "dispatch-",
            "offsite-",
            "cluster-watch-",
        ]
    );
    assert!(!h.log_share_definition.is_empty());
}
