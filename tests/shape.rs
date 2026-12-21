mod common;

use common::{add_now, temp_store};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Key;
use ellmephant::store::audience::Reader;
use ellmephant::store::health;
use ellmephant::store::record::{self, NewRecord};
use ellmephant::store::{self, Memory, Patch};

const DIM: usize = 8;

fn memory(key: &str, body: &str) -> Memory {
    Memory {
        key: Key::new(key).unwrap(),
        title: format!("Title {key}"),
        body: body.to_string(),
        ..Default::default()
    }
}

#[test]
fn memory_health_reports_body_shape_versions_and_outbound_links() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add_now(&conn, &embedder, &memory("a", &"x".repeat(100))).unwrap();
    add_now(&conn, &embedder, &memory("b", &"y".repeat(2500))).unwrap();
    add_now(
        &conn,
        &embedder,
        &memory("c", &format!("{} [[b]]", "z".repeat(4100))),
    )
    .unwrap();
    add_now(&conn, &embedder, &memory("d", &"w".repeat(8000))).unwrap();

    let patch = Patch {
        key: Some(Key::new("a").unwrap()),
        body: Some("x".repeat(200)),
        acted_by: Some(ellmephant::names::Pen::new("stet").unwrap()),
        ..Default::default()
    };
    store::merge(&conn, &patch).expect("rewrite a");

    let h = health::compute_seen(&conn, &Reader::everything()).expect("health");
    assert_eq!(h.rows, 4);
    assert_eq!(h.rows_over_2k, 3);
    assert_eq!(h.rows_over_4k, 2);
    assert_eq!(h.rows_over_8k, 1);
    assert_eq!(h.body_chars_median, Some(3303.0));
    assert_eq!(h.body_chars_p90, Some(8000.0));
    assert_eq!(h.outbound_link_pct, Some(25.0));
    assert_eq!(h.versions_per_row_median, Some(0.0));
    assert!(h.versions_per_row_mean.unwrap() > 0.0);
    assert!(h.shape_definition.contains("p90"));
    assert_eq!(h.versions_7d.days, 7);
    assert_eq!(h.versions_7d.total, 0);
}

#[test]
fn versions_7d_aggregates_consolidator_record_decisions() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let now = record::now(&conn).unwrap();
    for (i, (action, before, after)) in [
        ("rewrite", 100, 120),
        ("grow", 200, 400),
        ("split", 1000, 600),
        ("merge", 500, 700),
        ("discard", 0, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let detail = serde_json::json!({
            "action": action,
            "outcome": "filed",
            "before_chars": before,
            "after_chars": after,
        })
        .to_string();
        record::append(
            &conn,
            &NewRecord {
                source: "consolidator",
                kind: "run",
                level: Some("info"),
                status: Some("filed"),
                summary: &format!("decision {i}"),
                detail: Some(&detail),
                payload: None,
                subject: Some(&format!("short_term:{i}")),
                trace_id: None,
                dedupe_key: Some(&format!("short_term:{i}:receipt")),
                actor: None,
                promoted_to: None,
                keep_until: None,
            },
            &now,
        )
        .unwrap();
    }
    let h = health::compute_seen(&conn, &Reader::everything()).expect("health");
    let w = &h.versions_7d;
    assert_eq!(w.total, 5);
    assert_eq!(w.rewritten, 2);
    assert_eq!(w.grown, 2);
    assert_eq!(w.split, 1);
    assert_eq!(w.merged, 1);
    assert_eq!(w.discarded, 1);
    assert_eq!(w.before_chars_median, Some(200.0));
    assert!(h.weekly_definition.contains("no keys"));
}
