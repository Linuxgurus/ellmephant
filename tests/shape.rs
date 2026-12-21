mod common;

use common::{add_now, temp_store};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Audience, Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::consolidator::{self, ReceiptInput};
use ellmephant::store::health;
use ellmephant::store::record::{self, NewRecord};
use ellmephant::store::{self, Memory, Patch};
use rusqlite::Connection;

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

fn seed_pens(conn: &Connection) {
    let sql = "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('cline', 'self', (SELECT id FROM pen WHERE name = 'james'));";
    conn.execute_batch(sql).expect("seed pens");
}

fn enqueue(conn: &Connection, information: &str) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, audience, status)
         VALUES (?1, 'stet', 'remember', 'public', 'pending')",
        [information],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

#[test]
fn consolidator_record_decisions_are_content_free() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed_pens(&conn);
    let embedder = HashEmbedder::new(DIM);
    let mem = Memory {
        key: Key::new("secret-memory-key").unwrap(),
        title: "Secret Title Needle".to_string(),
        body: "secret body needle words".to_string(),
        audience: Audience::new("public").unwrap(),
        owner: Some(Pen::new("stet").unwrap()),
        asserted_by: Some(Pen::new("stet").unwrap()),
        ..Default::default()
    };
    add_now(&conn, &embedder, &mem).unwrap();

    let create_id = enqueue(&conn, "secret queue info create");
    consolidator::claim(&conn, &Pen::new("stet").unwrap())
        .expect("claim")
        .expect("item");
    consolidator::receipt(
        &conn,
        &Pen::new("stet").unwrap(),
        &ReceiptInput {
            id: create_id,
            outcome: "create",
            filed_key: Some("secret-memory-key"),
            reason: None,
            receipt: Some("filed receipt text"),
        },
    )
    .expect("create receipt");

    let discard_id = enqueue(&conn, "secret queue info discard");
    consolidator::claim(&conn, &Pen::new("stet").unwrap())
        .expect("claim")
        .expect("item");
    consolidator::receipt(
        &conn,
        &Pen::new("stet").unwrap(),
        &ReceiptInput {
            id: discard_id,
            outcome: "discard",
            filed_key: None,
            reason: Some("raw-private-reason"),
            receipt: None,
        },
    )
    .expect("discard receipt");

    let expired_id = enqueue(&conn, "secret queue info expired");
    consolidator::claim(&conn, &Pen::new("stet").unwrap())
        .expect("claim")
        .expect("item");
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired_id],
    )
    .expect("expire claim");
    consolidator::receipt(
        &conn,
        &Pen::new("stet").unwrap(),
        &ReceiptInput {
            id: expired_id,
            outcome: "create",
            filed_key: Some("secret-memory-key"),
            reason: None,
            receipt: None,
        },
    )
    .expect("expired receipt");

    let mut stmt = conn
        .prepare(
            "SELECT subject, summary, detail FROM record
              WHERE source = 'consolidator' ORDER BY id",
        )
        .expect("prepare");
    let rows: Vec<(Option<String>, String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();
    assert_eq!(rows.len(), 3);

    let needles = [
        "secret-memory-key",
        "Secret Title Needle",
        "secret body needle",
        "secret queue info",
        "raw-private-reason",
        "filed receipt text",
        "filed_key",
        "\"reason\"",
    ];
    let all = rows
        .iter()
        .map(|(s, sum, d)| {
            format!(
                "{}\n{}\n{}",
                s.as_deref().unwrap_or(""),
                sum,
                d.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    for needle in needles {
        assert!(
            !all.contains(needle),
            "consolidator record leaks `{needle}`: {all}"
        );
    }
    for (i, (subject, summary, detail)) in rows.iter().enumerate() {
        let id = [create_id, discard_id, expired_id][i];
        assert_eq!(
            subject.as_deref(),
            Some(format!("short_term:{id}").as_str())
        );
        let detail = detail.as_deref().expect("detail");
        let v: serde_json::Value = serde_json::from_str(detail).expect("detail json");
        let obj = v.as_object().expect("object");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "action",
                "after_chars",
                "before_chars",
                "item_id",
                "outcome"
            ]
        );
        let action = obj["action"].as_str().unwrap();
        let outcome = obj["outcome"].as_str().unwrap();
        assert_eq!(*summary, format!("short_term #{id} {action} -> {outcome}"));
    }

    let h = health::compute_seen(&conn, &Reader::everything()).expect("health");
    let w = &h.versions_7d;
    assert_eq!(w.total, 3);
    assert_eq!(w.created, 1);
    assert_eq!(w.discarded, 2);
    assert_eq!(w.before_chars_median, Some(0.0));
    assert_eq!(w.after_chars_median, Some(24.0));
}
