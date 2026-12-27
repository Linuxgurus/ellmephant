//! #493 — group candidates, reserved anchor-pass slots, same_entity two-signal annotation, counts.

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Key;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

mod common;

const DIM: usize = 64;

fn store() -> (tempfile::TempDir, Connection, HashEmbedder) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    conn.execute_batch(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
         INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'));
         INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));",
    )
    .unwrap();
    let embedder = HashEmbedder::new(DIM);
    store::short_term_vec::ensure(&conn, DIM).expect("short_term_vec");
    (dir, conn, embedder)
}

fn add_memory(
    conn: &Connection,
    embedder: &HashEmbedder,
    key: &str,
    title: &str,
    body: &str,
    tags: &[&str],
    subject_key: Option<&str>,
) -> i64 {
    let (id, _) = store::add(
        conn,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            subject_key: subject_key.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("add memory");
    common::settle(conn, embedder);
    id
}

fn memory_blob(conn: &Connection, memory_id: i64) -> Vec<u8> {
    conn.query_row(
        "SELECT embedding FROM document_vec WHERE vector_id = ?1",
        [memory_id],
        |r| r.get(0),
    )
    .expect("memory vector")
}

fn put_item_vec(conn: &Connection, id: i64, blob: &[u8]) {
    conn.execute("DELETE FROM short_term_vec WHERE vector_id = ?1", [id])
        .expect("clear vec");
    conn.execute(
        "INSERT INTO short_term_vec(vector_id, embedding) VALUES (?1, ?2)",
        rusqlite::params![id, blob],
    )
    .expect("put vec");
}

#[allow(clippy::too_many_arguments)]
fn enqueue_item(
    conn: &Connection,
    subject_key: &str,
    subject_id: Option<i64>,
    group_id: Option<&str>,
    tags: &[&str],
    affects: &[&str],
) -> i64 {
    let tags_json = serde_json::to_string(tags).unwrap();
    let affects_json = serde_json::to_string(affects).unwrap();
    conn.execute(
        "INSERT INTO short_term (information, subject_key, subject_id, facts, tags, affects, pen, kind, status, group_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'stet', 'remember', 'grouped', ?7)",
        rusqlite::params![
            format!("{subject_key}\nfact"),
            subject_key,
            subject_id,
            serde_json::to_string(&[format!("{subject_key} fact")]).unwrap(),
            tags_json,
            affects_json,
            group_id
        ],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

#[test]
fn exact_subject_join_returns_same_entity_and_counts() {
    let (_d, conn, embedder) = store();
    let jane = add_memory(
        &conn,
        &embedder,
        "jane-face",
        "Jane face",
        "face facts",
        &["shared"],
        Some("jane-doe"),
    );
    add_memory(&conn, &embedder, "other", "Other", "other facts", &[], None);
    let sid: i64 = conn
        .query_row("SELECT subject_id FROM memory WHERE id = ?1", [jane], |r| {
            r.get(0)
        })
        .unwrap();
    let id = enqueue_item(&conn, "jane-doe", Some(sid), None, &["shared"], &[]);
    let out = store::consolidator::neighbours(&conn, Some(&embedder), id, 8, None).unwrap();
    let cand = out
        .neighbours
        .iter()
        .find(|n| n.key == "jane-face")
        .expect("exact subject candidate");
    assert!(cand.via.contains("subject"), "{}", cand.via);
    assert!(cand.same_entity, "subject_id equality is same_entity");
    assert_eq!(cand.tag_overlap, 1);
    assert_eq!(out.counts.same_entity_true, 1);
    assert_eq!(out.counts.same_entity_false, 0);
    assert_eq!(out.counts.tag_overlap, 1);
    assert!(!out.counts.would_create_while_candidate_existed);
    assert!(!out.neighbours.iter().any(|n| n.key == "other"));
}

#[test]
fn legacy_row_needs_both_anchor_and_semantic_support_for_same_entity() {
    let (_d, conn, embedder) = store();
    let legacy_id = add_memory(
        &conn,
        &embedder,
        "jane-doe-face",
        "Jane Doe face",
        "face facts",
        &[],
        None,
    );
    let blob = memory_blob(&conn, legacy_id);
    // Make it a legacy null row (the test store minted a subject on create).
    conn.execute(
        "UPDATE memory SET subject_id = NULL WHERE id = ?1",
        [legacy_id],
    )
    .unwrap();

    // Semantic support present: per-fact KNN finds it and anchor passes -> true.
    let id = enqueue_item(&conn, "jane-doe", None, None, &[], &[]);
    put_item_vec(&conn, id, &blob);
    let out = store::consolidator::neighbours(&conn, Some(&embedder), id, 8, None).unwrap();
    let cand = out
        .neighbours
        .iter()
        .find(|n| n.key == "jane-doe-face")
        .expect("legacy candidate");
    assert!(cand.via.contains("semantic"), "{}", cand.via);
    assert!(cand.anchor_score.unwrap() >= 1.0);
    assert!(cand.same_entity);
    assert_eq!(out.counts.same_entity_true, 1);
    assert!(out.semantic_error.is_none(), "{:?}", out.semantic_error);

    // Anchor passes but no semantic support (arrived only via affects) -> false.
    let id2 = enqueue_item(&conn, "jane-doe", None, None, &[], &["jane-doe-face"]);
    let out2 = store::consolidator::neighbours(&conn, None, id2, 8, None).unwrap();
    let cand2 = out2
        .neighbours
        .iter()
        .find(|n| n.key == "jane-doe-face")
        .expect("affects candidate");
    assert!(cand2.via.contains("affects"), "{}", cand2.via);
    assert!(
        cand2.anchor_score.unwrap() >= 1.0,
        "anchor pass still reported"
    );
    assert!(!cand2.same_entity, "needs BOTH signals");
    assert_eq!(out2.counts.same_entity_true, 0);
    assert_eq!(out2.counts.anchor_pass, 1);
    assert!(out2.counts.would_create_while_candidate_existed);
    assert!(
        out2.semantic_error
            .as_deref()
            .is_some_and(|e| e.contains("no stored vector and no embedder")),
        "{:?}",
        out2.semantic_error
    );
}

#[test]
fn same_entity_legacy_is_top_two_by_anchor_and_group_facts_dedupe() {
    let (_d, conn, embedder) = store();
    let mut ids = Vec::new();
    for n in ["one", "two", "three"] {
        let key = format!("jane-doe-{n}");
        let mid = add_memory(
            &conn,
            &embedder,
            &key,
            &format!("Jane Doe {n}"),
            "jane facts",
            &[],
            None,
        );
        conn.execute("UPDATE memory SET subject_id = NULL WHERE id = ?1", [mid])
            .unwrap();
        ids.push((key, mid));
    }
    let blob = memory_blob(&conn, ids[0].1);
    let affects: Vec<&str> = ids.iter().map(|(k, _)| k.as_str()).collect();
    // Two queue rows in the same group, same subject_key, both pointing at the same candidates.
    let group = "stg-dedupe-test";
    let a = enqueue_item(&conn, "jane-doe", None, Some(group), &[], &affects);
    let b = enqueue_item(&conn, "jane-doe", None, Some(group), &[], &affects);
    put_item_vec(&conn, a, &blob);
    // Different far vector for b so its KNN does not add new candidates.
    let far = {
        let mut v = vec![0.0f32; DIM];
        v[0] = 1.0;
        ellmephant::index::vec::to_blob(&v)
    };
    put_item_vec(&conn, b, &far);

    let out = store::consolidator::neighbours(&conn, Some(&embedder), a, 8, None).unwrap();
    assert_eq!(
        out.neighbours.len(),
        3,
        "deduped by key across both group facts"
    );
    let true_count = out.neighbours.iter().filter(|n| n.same_entity).count();
    assert_eq!(true_count, 2, "top 1-2 by anchor among legacy eligible");
    assert_eq!(out.counts.same_entity_true, 2);
    assert_eq!(out.counts.same_entity_false, 1);
    assert_eq!(out.counts.candidates, 3);
}

#[test]
fn union_is_capped_ten_and_reserves_slots_for_anchor_pass() {
    let (_d, conn, embedder) = store();
    // Create 12 candidate memories; the 11th/12th share the subject anchor tokens and arrive via
    // affects so they are in the union alongside many closer KNN rows.
    let mut keys = Vec::new();
    for i in 0..12 {
        let key = format!("row-{i}");
        let title = if i >= 10 {
            format!("Jane Doe distinctive {i}")
        } else {
            format!("Unrelated topic {i}")
        };
        let mid = add_memory(&conn, &embedder, &key, &title, "body", &[], None);
        conn.execute("UPDATE memory SET subject_id = NULL WHERE id = ?1", [mid])
            .unwrap();
        keys.push(key);
    }
    // Queue group with 4 facts, each KNN top-4 over the 12 rows; use affects to guarantee the
    // anchor-pass rows enter the union even if KNN's top-4 cuts them.
    let group = "stg-cap-test";
    let affects: Vec<&str> = keys.iter().map(String::as_str).collect();
    let item = enqueue_item(&conn, "jane-doe", None, Some(group), &[], &affects);
    let blob = memory_blob(
        &conn,
        conn.query_row("SELECT id FROM memory WHERE key = 'row-0'", [], |r| {
            r.get(0)
        })
        .unwrap(),
    );
    put_item_vec(&conn, item, &blob);
    let out = store::consolidator::neighbours(&conn, Some(&embedder), item, 8, None).unwrap();
    assert_eq!(out.counts.union_candidates, 12);
    assert_eq!(out.counts.candidates, 10, "union capped at 10 shown");
    assert_eq!(
        out.counts.anchor_pass, 2,
        "both anchor-pass rows reserved into the shown 10"
    );
    assert!(out.neighbours.iter().any(|n| n.key == "row-10"));
    assert!(out.neighbours.iter().any(|n| n.key == "row-11"));
}
