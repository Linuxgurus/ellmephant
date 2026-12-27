//! #396 — store-side consolidator v2: neighbour pull + group consumption.

mod common;

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder};
use ellmephant::error::Result as EResult;
use ellmephant::index;
use ellmephant::names::{Key, Pen};
use ellmephant::store::consolidator;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    seed_pens(&conn);
    (dir, conn)
}

fn seed_pens(conn: &Connection) {
    let sql = "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('cline', 'self', (SELECT id FROM pen WHERE name = 'james'));";
    conn.execute_batch(sql).expect("seed pens");
}

fn pen(name: &str) -> Pen {
    Pen::new(name).expect("pen")
}

fn enqueue(conn: &Connection, information: &str, author: &str, _audience: Option<&str>) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, status)
         VALUES (?1, ?2, 'remember', 'pending')",
        rusqlite::params![information, author],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

fn enqueue_kind(
    conn: &Connection,
    information: &str,
    author: &str,
    _audience: Option<&str>,
    kind: &str,
) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, status)
         VALUES (?1, ?2, ?3, 'pending')",
        rusqlite::params![information, author, kind],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

fn age(conn: &Connection, id: i64, offset: &str) {
    conn.execute(
        "UPDATE short_term SET created = datetime('now', ?1) WHERE id = ?2",
        rusqlite::params![offset, id],
    )
    .expect("age item");
}

fn pull(
    conn: &Connection,
    embedder: Option<&dyn Embedder>,
    who: &str,
    limit: usize,
) -> consolidator::GroupPull {
    consolidator::group_pull(conn, embedder, &pen(who), limit, None).expect("group_pull")
}

fn create_vec_table(conn: &Connection) {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE short_term_vec USING vec0(\
         vector_id INTEGER PRIMARY KEY, embedding float[4] distance_metric=cosine)",
    )
    .expect("vec table");
}

fn put_vec(conn: &Connection, id: i64, vector: &[f32]) {
    conn.execute(
        "INSERT INTO short_term_vec(vector_id, embedding) VALUES (?1, ?2)",
        rusqlite::params![id, index::vec::to_blob(vector)],
    )
    .expect("put vec");
}

struct FixedEmbedder {
    vector: Vec<f32>,
}

impl Embedder for FixedEmbedder {
    fn dim(&self) -> usize {
        self.vector.len()
    }

    fn model_id(&self) -> &str {
        "fixed-test"
    }

    fn embed(&self, texts: &[String]) -> EResult<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| self.vector.clone()).collect())
    }
}

fn add_memory(conn: &Connection, embedder: &HashEmbedder, key: &str, title: &str, body: &str) {
    store::add(
        conn,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            asserted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .expect("add memory");
    common::settle(conn, embedder);
}

#[test]
fn seed_with_no_neighbours_files_alone_and_marks_the_group() {
    let (_dir, conn) = store();
    let seed = enqueue(&conn, "lonesome quokka note", "stet", None);
    age(&conn, seed, "-2 hours");
    let embedder = HashEmbedder::new(64);

    let out = pull(&conn, Some(&embedder), "stet", 8);
    let group_id = out.group_id.expect("group id");
    assert!(group_id.starts_with(&format!("stg-{seed}-")), "{group_id}");
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].id, seed);
    assert!(out.items[0].via.is_none());
    assert!(
        out.semantic_error
            .as_deref()
            .is_some_and(|e| e.contains("short_term_vec")),
        "{:?}",
        out.semantic_error
    );

    let (status, claimed_by, stored_group): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT status, claimed_by, group_id FROM short_term WHERE id = ?1",
            [seed],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!(status, "grouped");
    assert_eq!(claimed_by.as_deref(), Some("stet"));
    assert_eq!(stored_group.as_deref(), Some(group_id.as_str()));

    let rows = consolidator::group(&conn, &group_id).expect("group");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, seed);
    assert_eq!(rows[0].group_id.as_deref(), Some(group_id.as_str()));
}

#[test]
fn same_subject_bucket_is_grouped_and_different_subject_is_not() {
    let (_dir, conn) = store();
    let seed = enqueue_about(
        &conn,
        "gateway",
        "gateway\nzanzibar gateway note",
        &["zanzibar gateway note"],
        &[],
    );
    age(&conn, seed, "-2 hours");
    let same = enqueue_about(
        &conn,
        " Gateway ",
        "gateway\nanother zanzibar memory",
        &["another zanzibar memory"],
        &[],
    );
    let other = enqueue_about(
        &conn,
        "database",
        "database\nunrelated penguin fact",
        &["unrelated penguin fact"],
        &[],
    );

    let out = pull(&conn, None, "stet", 8);
    let group_id = out.group_id.clone().expect("group id");
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, same]
    );
    assert_eq!(out.items[1].via.as_deref(), Some("same-subject"));
    assert_eq!(out.items[0].subject_key, "gateway");
    assert_eq!(out.items[1].subject_key, " Gateway ");
    assert!(!out.items.iter().any(|i| i.id == other));

    for id in [seed, same] {
        let (status, gid): (String, Option<String>) = conn
            .query_row(
                "SELECT status, group_id FROM short_term WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("row");
        assert_eq!(status, "grouped");
        assert_eq!(gid.as_deref(), Some(group_id.as_str()));
    }
    let (status, gid): (String, Option<String>) = conn
        .query_row(
            "SELECT status, group_id FROM short_term WHERE id = ?1",
            [other],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("other");
    assert_eq!(status, "pending");
    assert!(gid.is_none());

    let again = pull(&conn, None, "stet", 8);
    assert!(again.group_id.is_none());
    assert!(again.items.is_empty());
}

#[test]
fn subject_id_partition_joins_rows_with_different_subject_keys() {
    let (_dir, conn) = store();
    conn.execute("INSERT INTO subject (key) VALUES ('jane-doe')", [])
        .unwrap();
    let sid: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'jane-doe'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let seed = enqueue_about(&conn, "jane-face", "jane-face\nface", &["face"], &[]);
    age(&conn, seed, "-2 hours");
    let other_key = enqueue_about(
        &conn,
        "jane-health",
        "jane-health\nhealth",
        &["health"],
        &[],
    );
    conn.execute(
        "UPDATE short_term SET subject_id = ?1 WHERE id IN (?2, ?3)",
        rusqlite::params![sid, seed, other_key],
    )
    .unwrap();
    let unrelated = enqueue_about(&conn, "bob", "bob\njane health?", &["health"], &[]);
    conn.execute(
        "UPDATE short_term SET subject_id = (SELECT id FROM subject WHERE key = 'jane-doe') WHERE id = ?1",
        [other_key],
    )
    .unwrap();
    let _ = unrelated;
    let out = pull(&conn, None, "stet", 8);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, other_key],
        "subject_id equality joins the bucket"
    );
    assert_eq!(out.items[1].subject_id, Some(sid));
}

#[test]
fn semantic_orders_same_subject_bucket_by_distance_within_threshold() {
    let (_dir, conn) = store();
    let seed = enqueue_about(&conn, "alpha", "alphaone seed", &["alphaone seed"], &[]);
    age(&conn, seed, "-2 hours");
    let near = enqueue_about(&conn, "alpha", "alphaone bravo", &["alphaone bravo"], &[]);
    let far = enqueue_about(&conn, "alpha", "gamma delta", &["gamma delta"], &[]);
    create_vec_table(&conn);
    put_vec(&conn, near, &[0.9, 0.1, 0.0, 0.0]);
    put_vec(&conn, far, &[0.8, 0.2, 0.0, 0.0]);
    let embedder = FixedEmbedder {
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };

    let out = pull(&conn, Some(&embedder), "stet", 8);
    assert!(out.semantic_error.is_none(), "{:?}", out.semantic_error);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, near, far],
        "seed first, then semantic distance"
    );
    let near_item = out.items.iter().find(|i| i.id == near).expect("near");
    assert_eq!(near_item.via.as_deref(), Some("same-subject"));
    assert!(near_item.distance.expect("near distance") < 0.01);
    let far_item = out.items.iter().find(|i| i.id == far).expect("far");
    assert_eq!(far_item.via.as_deref(), Some("same-subject"));
}

#[test]
fn bucket_cap_config_limits_group_and_leaves_rest_pending() {
    let (_dir, conn) = store();
    let seed = enqueue_about(&conn, "alpha", "alphaone seed", &["seed"], &[]);
    age(&conn, seed, "-2 hours");
    let near = enqueue_about(&conn, "alpha", "alpha near", &["near"], &[]);
    let far = enqueue_about(&conn, "alpha", "alpha far", &["far"], &[]);
    create_vec_table(&conn);
    put_vec(&conn, near, &[1.0, 0.0, 0.0, 0.0]);
    put_vec(&conn, far, &[0.0, 1.0, 0.0, 0.0]);
    let embedder = FixedEmbedder {
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };
    conn.execute(
        "INSERT OR REPLACE INTO config (key, value, source) VALUES ('short_term_group_bucket_cap', '2', 'test')",
        [],
    )
    .unwrap();

    let out = pull(&conn, Some(&embedder), "stet", 8);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, near],
        "bucket cap 2 keeps seed + nearest; far stays pending"
    );
    let status: String = conn
        .query_row("SELECT status FROM short_term WHERE id = ?1", [far], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(status, "pending");
}

#[test]
fn semantic_max_distance_orders_only_within_threshold() {
    let (_dir, conn) = store();
    let seed = enqueue_about(&conn, "alpha", "alphaseed", &["seed"], &[]);
    age(&conn, seed, "-2 hours");
    let far = enqueue_about(&conn, "alpha", "omegafar", &["far"], &[]);
    let near = enqueue_about(&conn, "alpha", "betanear", &["near"], &[]);
    create_vec_table(&conn);
    put_vec(&conn, far, &[0.0, 1.0, 0.0, 0.0]);
    put_vec(&conn, near, &[0.9, 0.1, 0.0, 0.0]);
    let embedder = FixedEmbedder {
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };
    conn.execute(
        "INSERT OR REPLACE INTO config (key, value, source) VALUES ('short_term_group_max_distance', '0.5', 'test')",
        [],
    )
    .unwrap();

    let out = consolidator::group_pull(&conn, Some(&embedder), &pen("stet"), 8, None)
        .expect("group_pull");
    assert!(out.semantic_error.is_none(), "{:?}", out.semantic_error);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, near, far]
    );
    assert!(out.items[1].distance.is_some(), "near within 0.5");
    assert!(
        out.items[2].distance.is_none(),
        "far beyond 0.5 is still in the same-subject bucket, ordered by id"
    );
}

#[test]
fn semantic_knn_batches_above_the_sqlite_vec_k_cap() {
    let (_dir, conn) = store();
    let seed = enqueue_about(&conn, "alpha", "seedepsilon", &["seed"], &[]);
    age(&conn, seed, "-2 hours");
    let near = enqueue_about(&conn, "alpha", "nearzeta", &["near"], &[]);
    let far = enqueue_about(&conn, "alpha", "fareta", &["far"], &[]);
    create_vec_table(&conn);
    {
        let tx = conn.unchecked_transaction().expect("tx");
        let mut stmt = tx
            .prepare("INSERT INTO short_term_vec(vector_id, embedding) VALUES (?1, ?2)")
            .expect("prepare");
        let decoy = index::vec::to_blob(&[0.0, 1.0, 0.0, 0.0]);
        for id in -4095..=-1 {
            stmt.execute(rusqlite::params![id, decoy])
                .expect("insert decoy");
        }
        drop(stmt);
        tx.commit().expect("commit");
    }
    put_vec(&conn, near, &[1.0, 0.0, 0.0, 0.0]);
    put_vec(&conn, far, &[0.0, 1.0, 0.0, 0.0]);
    let total: i64 = conn
        .query_row("SELECT count(*) FROM short_term_vec", [], |r| r.get(0))
        .expect("count");
    assert!(
        total > 4096,
        "test needs more than sqlite-vec's k cap: {total}"
    );
    let embedder = FixedEmbedder {
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };

    let out = pull(&conn, Some(&embedder), "stet", 8);
    assert!(out.semantic_error.is_none(), "{:?}", out.semantic_error);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, near, far]
    );
    let near_item = out.items.iter().find(|i| i.id == near).expect("near");
    assert_eq!(near_item.via.as_deref(), Some("same-subject"));
    assert!(near_item.distance.expect("near distance") < 0.01);
}

#[test]
fn no_neighbours_and_lookup_failed_are_distinguishable() {
    let (_dir, conn) = store();
    let seed = enqueue(&conn, "quiet meadow fact", "stet", None);
    age(&conn, seed, "-2 hours");
    let embedder = HashEmbedder::new(64);

    let failed = pull(&conn, Some(&embedder), "stet", 8);
    assert_eq!(failed.items.len(), 1);
    assert!(
        failed
            .semantic_error
            .as_deref()
            .is_some_and(|e| e.contains("short_term_vec")),
        "{:?}",
        failed.semantic_error
    );

    create_vec_table(&conn);
    let seed2 = enqueue(&conn, "silent glacier fact", "stet", None);
    age(&conn, seed2, "-2 hours");
    conn.execute(
        "UPDATE short_term SET status = 'filed' WHERE id = ?1",
        [seed],
    )
    .expect("clear first");
    let empty = pull(&conn, Some(&embedder), "stet", 8);
    assert_eq!(empty.items.len(), 1);
    assert_eq!(empty.items[0].id, seed2);
    assert!(empty.semantic_error.is_none(), "{:?}", empty.semantic_error);
}

#[test]
fn forget_items_are_never_grouped_or_seeded() {
    let (_dir, conn) = store();
    let forget_only = enqueue_kind(&conn, "zanzibar forget only", "stet", None, "forget");
    age(&conn, forget_only, "-2 hours");
    let empty = pull(&conn, None, "stet", 8);
    assert!(empty.group_id.is_none());
    assert!(empty.items.is_empty());

    let seed = enqueue(&conn, "zanzibar remember seed", "stet", None);
    age(&conn, seed, "-2 hours");
    let forget = enqueue_kind(&conn, "zanzibar forget neighbour", "stet", None, "forget");
    let remember = enqueue(&conn, "zanzibar remember neighbour", "stet", None);
    let out = pull(&conn, None, "stet", 8);
    let ids: Vec<i64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![seed, remember]);
    assert!(!ids.contains(&forget));

    let (status, gid): (String, Option<String>) = conn
        .query_row(
            "SELECT status, group_id FROM short_term WHERE id = ?1",
            [forget],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("forget row");
    assert_eq!(status, "pending");
    assert!(gid.is_none());
}

#[test]
fn expired_items_are_excluded() {
    let (_dir, conn) = store();
    let expired_seed = enqueue(&conn, "ancient zanzibar seed", "stet", None);
    age(&conn, expired_seed, "-3 hours");
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired_seed],
    )
    .expect("expire seed");
    let seed = enqueue(&conn, "fresh zanzibar seed", "stet", None);
    age(&conn, seed, "-2 hours");
    let expired_neighbour = enqueue(&conn, "expired zanzibar neighbour", "stet", None);
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 hour') WHERE id = ?1",
        [expired_neighbour],
    )
    .expect("expire neighbour");

    let out = pull(&conn, None, "stet", 8);
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].id, seed);
    let left: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term WHERE id IN (?1, ?2)",
            [expired_seed, expired_neighbour],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(left, 0, "expired items moved out of the queue");
    let discarded: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term_discard WHERE reason = 'expired' AND information LIKE '%zanzibar%'",
            [],
            |r| r.get(0),
        )
        .expect("discard count");
    assert_eq!(discarded, 2);
}

fn enqueue_about(
    conn: &Connection,
    about: &str,
    information: &str,
    facts: &[&str],
    tags: &[&str],
) -> i64 {
    let facts_json = serde_json::to_string(facts).unwrap();
    let tags_json = serde_json::to_string(tags).unwrap();
    conn.execute(
        "INSERT INTO short_term (information, subject_key, facts, tags, pen, kind, status) \
         VALUES (?1, ?2, ?3, ?4, 'stet', 'remember', 'pending')",
        rusqlite::params![information, about, facts_json, tags_json],
    )
    .expect("enqueue about");
    conn.last_insert_rowid()
}

#[test]
fn same_about_items_are_pulled_first() {
    let (_dir, conn) = store();
    let seed = enqueue_about(
        &conn,
        "gateway",
        "gateway\nis a pod",
        &["is a pod"],
        &["network"],
    );
    age(&conn, seed, "-2 hours");
    let same_about = enqueue_about(
        &conn,
        " Gateway ",
        "gateway\nreached by name",
        &["reached by name"],
        &["dns"],
    );
    let other = enqueue_about(
        &conn,
        "database",
        "gateway\nunrelated database fact",
        &["unrelated database fact"],
        &[],
    );

    let out = pull(&conn, None, "stet", 1);
    assert_eq!(
        out.items.len(),
        2,
        "whole bucket pulled regardless of limit"
    );
    assert_eq!(out.items[0].id, seed);
    assert_eq!(out.items[0].subject_key, "gateway");
    assert_eq!(out.items[0].facts, vec!["is a pod"]);
    assert_eq!(out.items[0].tags, vec!["network"]);
    assert_eq!(out.items[1].id, same_about);
    assert_eq!(out.items[1].via.as_deref(), Some("same-subject"));
    assert_eq!(out.items[1].subject_key, " Gateway ");
    assert_eq!(out.items[1].facts, vec!["reached by name"]);
    assert_eq!(out.items[1].tags, vec!["dns"]);
    assert!(!out.items.iter().any(|i| i.id == other));
}

#[test]
fn group_peek_reports_the_due_group_without_claiming_anything() {
    let (_dir, conn) = store();
    let seed = enqueue_about(
        &conn,
        "gateway",
        "gateway\nis a pod",
        &["is a pod"],
        &["network"],
    );
    age(&conn, seed, "-2 hours");
    let neighbour = enqueue_about(
        &conn,
        "gateway",
        "gateway\nreached by name",
        &["reached by name"],
        &[],
    );

    let peek = consolidator::group_peek(&conn, None, 8, None).expect("group_peek");
    assert_eq!(peek.group_id, None, "peek does not create a group");
    assert_eq!(peek.items.len(), 2);
    assert_eq!(peek.items[0].id, seed);
    assert_eq!(peek.items[1].id, neighbour);
    let states: Vec<(String, Option<String>, Option<String>)> = {
        let mut stmt = conn
            .prepare("SELECT status, claimed_by, group_id FROM short_term WHERE id IN (?1, ?2) ORDER BY id")
            .unwrap();
        stmt.query_map(rusqlite::params![seed, neighbour], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    };
    assert_eq!(
        states,
        vec![
            ("pending".to_string(), None, None),
            ("pending".to_string(), None, None),
        ],
        "peek leaves the queue untouched"
    );

    let pulled = pull(&conn, None, "stet", 8);
    assert!(pulled.group_id.is_some());
    assert_eq!(
        pulled.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![seed, neighbour]
    );
}

#[test]
fn group_peek_reports_stale_claims_and_expired_without_sweeping() {
    let (_dir, conn) = store();
    let stale = enqueue_about(&conn, "gateway", "gateway\nis a pod", &["is a pod"], &[]);
    age(&conn, stale, "-2 hours");
    conn.execute(
        "UPDATE short_term SET status = 'grouped', claimed_at = datetime('now', '-2 hours'), claimed_by = 'stet' WHERE id = ?1",
        [stale],
    )
    .expect("stale claim");
    let expired = enqueue_about(
        &conn,
        "database",
        "database\nexpired fact",
        &["expired fact"],
        &[],
    );
    conn.execute(
        "UPDATE short_term SET expiration = datetime('now', '-1 minute') WHERE id = ?1",
        [expired],
    )
    .expect("expire item");

    let peek = consolidator::group_peek(&conn, None, 8, None).expect("group_peek");
    assert!(peek.items.is_empty(), "no pending seed yet");
    assert_eq!(peek.stale_claims, 1);
    assert_eq!(peek.expired, 1);
    let status: String = conn
        .query_row(
            "SELECT status FROM short_term WHERE id = ?1",
            [stale],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "grouped", "peek leaves the stale claim untouched");
    let left: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term WHERE id = ?1",
            [expired],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1, "peek leaves the expired item untouched");

    // The woken worker's pull recovers the stale claim (now a seed again) and sweeps the expired one.
    let out = pull(&conn, None, "stet", 8);
    assert_eq!(out.stale_claims, 0);
    assert_eq!(out.expired, 0);
    assert_eq!(
        out.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![stale],
        "the recovered stale claim is pulled as the seed"
    );
    let discarded: i64 = conn
        .query_row(
            "SELECT count(*) FROM short_term_discard WHERE reason = 'expired' AND information LIKE '%database%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(discarded, 1);
}

#[test]
fn hold_blocks_seed_until_past_and_config_overrides_it() {
    let (_dir, conn) = store();
    let item = enqueue(&conn, "held koala note", "stet", None);
    let embedder = HashEmbedder::new(64);

    let inside = pull(&conn, Some(&embedder), "stet", 8);
    assert!(inside.group_id.is_none());
    assert!(inside.items.is_empty());

    age(&conn, item, "-61 minutes");
    let out = pull(&conn, Some(&embedder), "stet", 8);
    assert_eq!(out.group_id.as_deref().map(|_| ()), Some(()));
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].id, item);

    let second = enqueue(&conn, "held wombat note", "stet", None);
    age(&conn, second, "-20 seconds");
    conn.execute(
        "INSERT INTO config (key, value, source)
         VALUES ('short_term_hold_secs', '10', 'test')",
        [],
    )
    .expect("config");
    let quick = pull(&conn, Some(&embedder), "stet", 8);
    assert_eq!(quick.items.len(), 1);
    assert_eq!(quick.items[0].id, second);
}

#[test]
fn already_claimed_candidates_are_excluded_not_stolen() {
    let (_dir, conn) = store();
    let seed = enqueue(&conn, "zanzibar seed for pooling", "stet", None);
    age(&conn, seed, "-2 hours");
    let claimed = enqueue(&conn, "zanzibar claimed elsewhere", "stet", None);
    conn.execute(
        "UPDATE short_term SET status = 'grouped', claimed_at = datetime('now'), claimed_by = 'james', group_id = 'old-group' WHERE id = ?1",
        [claimed],
    )
    .expect("claim candidate");
    let free = enqueue(&conn, "zanzibar free candidate", "stet", None);

    let out = pull(&conn, None, "stet", 8);
    let ids: Vec<i64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![seed, free]);
    assert!(!ids.contains(&claimed));

    let (status, claimed_by, gid): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT status, claimed_by, group_id FROM short_term WHERE id = ?1",
            [claimed],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("claimed row");
    assert_eq!(status, "grouped");
    assert_eq!(claimed_by.as_deref(), Some("james"));
    assert_eq!(gid.as_deref(), Some("old-group"));
}

#[test]
fn failure_rolls_back_the_whole_group() {
    let (_dir, conn) = store();
    let seed = enqueue(&conn, "zanzibar rollback seed", "stet", None);
    age(&conn, seed, "-2 hours");
    let neighbour = enqueue(&conn, "zanzibar rollback neighbour", "stet", None);
    conn.execute(
        &format!(
            "CREATE TRIGGER block_group_{neighbour} BEFORE UPDATE OF status ON short_term
             WHEN old.id = {neighbour} AND new.status = 'grouped'
             BEGIN SELECT RAISE(ABORT, 'blocked by test'); END"
        ),
        [],
    )
    .expect("trigger");

    let err = consolidator::group_pull(&conn, None, &pen("stet"), 8, None)
        .expect_err("group update aborted");
    assert!(
        err.to_string().contains("blocked by test") || err.to_string().contains("constraint"),
        "{err}"
    );

    for id in [seed, neighbour] {
        let (status, claimed_at, claimed_by, gid): (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT status, claimed_at, claimed_by, group_id FROM short_term WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("row");
        assert_eq!(status, "pending");
        assert!(claimed_at.is_none());
        assert!(claimed_by.is_none());
        assert!(gid.is_none());
    }
}

mod doors {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use ellmephant::config::Config;
    use ellmephant::http::{HttpState, LockWatch};
    use ellmephant::mcp::{MemoryServer, http_router};
    use ellmephant::model::Spec;
    use ellmephant::store::session::Session;
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use tower::ServiceExt as _;

    fn session(paths: &Paths) -> Session {
        paths.ensure().expect("store root");
        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        cfg.validate().expect("valid config");
        let spec = Spec::from_config(&cfg, paths);
        Session::open(paths.clone(), cfg, spec)
            .expect("open session")
            .with_embedder(Box::new(HashEmbedder::new(64)))
    }

    fn conn_path(conn: &Connection) -> std::path::PathBuf {
        let path: String = conn
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
                |r| r.get(0),
            )
            .expect("db file");
        std::path::Path::new(&path)
            .parent()
            .expect("db dir")
            .to_path_buf()
    }

    async fn http_call(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = match body {
            Some(b) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn mcp_group_pull_and_group_round_trip() {
        let (_dir, conn) = store();
        let seed = enqueue(&conn, "mcp zanzibar seed", "stet", Some("public"));
        age(&conn, seed, "-2 hours");
        let neighbour = enqueue(&conn, "mcp zanzibar neighbour", "stet", Some("public"));
        let paths = Paths::from_root(conn_path(&conn));
        drop(conn);
        let s = session(&paths);
        let server = MemoryServer::new(s).with_identity("stet");

        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let handle = tokio::spawn(async move {
            server
                .serve(server_io)
                .await
                .expect("serve")
                .waiting()
                .await
                .expect("wait");
        });
        let client = ().serve(client_io).await.expect("client handshake");
        let call = |name: &'static str, args: serde_json::Value| {
            let client = client.clone();
            async move {
                let result = client
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(args.as_object().expect("object").clone()),
                    )
                    .await
                    .expect("tool call");
                (
                    result.is_error.unwrap_or(false),
                    result
                        .content
                        .iter()
                        .find_map(|c| c.as_text())
                        .map(|t| t.text.clone())
                        .unwrap_or_default(),
                )
            }
        };

        let (err, body) = call("short_term_group_pull", serde_json::json!({})).await;
        assert!(!err, "{body}");
        let pulled: serde_json::Value = serde_json::from_str(&body).expect("pull json");
        let group_id = pulled["group_id"].as_str().expect("group_id").to_string();
        assert_eq!(pulled["items"].as_array().unwrap().len(), 2, "{body}");
        assert!(pulled["items"][1].get("via").is_some(), "{body}");

        let (err, body) = call(
            "short_term_group",
            serde_json::json!({ "group_id": group_id }),
        )
        .await;
        assert!(!err, "{body}");
        let group: serde_json::Value = serde_json::from_str(&body).expect("group json");
        assert_eq!(group["count"], 2, "{body}");
        let ids: Vec<i64> = group["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, vec![seed, neighbour]);
        assert!(
            group["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i["status"] == "grouped")
        );
        handle.abort();
    }

    #[tokio::test]
    async fn http_group_pull_and_group_round_trip() {
        let (_dir, conn) = store();
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by)
             SELECT id, ?2, NULL FROM pen WHERE name = ?1",
            rusqlite::params!["stet", ellmephant::store::credential::digest("secret")],
        )
        .expect("credential");
        let seed = enqueue(&conn, "http zanzibar seed", "stet", Some("public"));
        age(&conn, seed, "-2 hours");
        let neighbour = enqueue(&conn, "http zanzibar neighbour", "stet", Some("public"));
        let embedder = HashEmbedder::new(64);
        add_memory(&conn, &embedder, "target-note", "Target", "target body");
        let paths = Paths::from_root(conn_path(&conn));
        drop(conn);
        let s = session(&paths);
        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        let watch = Arc::new(LockWatch::new());
        let state = HttpState::new(paths, cfg, Arc::clone(&watch), Instant::now());
        let server = MemoryServer::with_watch(Arc::new(Mutex::new(s)), watch);
        let app = http_router(server, "127.0.0.1", state);

        let auth = [("X-Stet-From", "stet"), ("X-Stet-Auth", "secret")];
        let (status, body) = http_call(
            &app,
            "POST",
            "/short-term/group/pull?format=json",
            None,
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let pulled: serde_json::Value = serde_json::from_str(&body).expect("pull json");
        let group_id = pulled["group_id"].as_str().expect("group_id").to_string();
        assert_eq!(pulled["items"].as_array().unwrap().len(), 2, "{body}");

        let (status, body) = http_call(
            &app,
            "GET",
            &format!("/short-term/group?group_id={group_id}&format=json"),
            None,
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let group: serde_json::Value = serde_json::from_str(&body).expect("group json");
        assert_eq!(group["group_id"], group_id.as_str());
        assert_eq!(group["count"], 2, "{body}");
        let ids: Vec<i64> = group["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, vec![seed, neighbour]);
    }
}
