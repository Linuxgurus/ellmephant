mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::names::Pen;
use ellmephant::store::consolidator::{SplitPart, rebalance, split};
use ellmephant::store::session::Session;
use ellmephant::store::short_term::{self, DEFAULT_REPORT_DAYS, DEFAULT_SAMPLE_LIMIT};
use ellmephant::store::{self, Memory, links};
use rmcp::model::CallToolRequestParams;
use rmcp::{Peer, RoleClient, ServiceExt};
use rusqlite::Connection;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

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

fn learn(
    conn: &Connection,
    fact: &str,
    expiration: Option<&str>,
) -> Result<Vec<i64>, ellmephant::Error> {
    let facts = vec![fact.to_string()];
    short_term::learn(conn, "subject", &facts, &[], &[], &pen("stet"), expiration)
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

#[allow(clippy::too_many_arguments)]
fn discard(
    conn: &Connection,
    information: &str,
    author: &str,
    _audience: Option<&str>,
    age: &str,
    reason: &str,
    receipt: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO short_term_discard
            (information, pen, kind, created, discarded_at, reason, receipt)
         VALUES (?1, ?2, 'remember', datetime('now', ?3), datetime('now', ?3), ?4, ?5)",
        rusqlite::params![information, author, age, reason, receipt],
    )
    .expect("discard");
    conn.last_insert_rowid()
}

fn report(conn: &Connection, _who: &str, days: i64, sample_limit: usize) -> short_term::Report {
    short_term::report(conn, days, sample_limit).expect("report")
}

#[test]
fn an_empty_store_reports_zeros_and_nulls() {
    let (_dir, conn) = store();
    let out = report(&conn, "stet", DEFAULT_REPORT_DAYS, DEFAULT_SAMPLE_LIMIT);
    assert_eq!(out.window.days, 7);
    assert!(!out.window.since.is_empty());
    assert!(!out.window.until.is_empty());
    assert_eq!(out.discard.count, 0);
    assert!(out.discard.by_reason.is_empty());
    assert!(out.discard.sample.is_empty());
    assert_eq!(out.discard.total_relearned, 0);
    assert_eq!(out.discard.relearned_rows, 0);
    assert_eq!(out.refusals.count, 0);
    assert_eq!(out.refusals.over_cap_count, 0);
    assert_eq!(out.refusals.accepted_count, 0);
    assert_eq!(out.refusals.rate, None);
    assert_eq!(out.refusals.over_cap_rate, None);
    assert!(out.refusals.by_size_bucket.values().all(|&n| n == 0));
    assert_eq!(out.latency.filed_count, 0);
    assert_eq!(out.latency.p50_seconds, None);
    assert_eq!(out.latency.p90_seconds, None);
    assert_eq!(out.queue.pending, 0);
    assert_eq!(out.queue.oldest_pending_age_s, None);
    assert_eq!(out.queue.grouped, 0);
    assert_eq!(out.queue.discarded, 0);
    assert_eq!(out.queue.groups_of_one, 0);
}

#[test]
fn discard_window_reason_breakdown_and_sample_are_scoped() {
    let (_dir, conn) = store();
    let recent = discard(
        &conn,
        "recent duplicate",
        "stet",
        None,
        "-1 hour",
        "duplicate",
        Some("seen before"),
    );
    let _older = discard(
        &conn,
        "older low value",
        "stet",
        Some("public"),
        "-2 days",
        "low-value",
        None,
    );
    let _old = discard(
        &conn,
        "ten day old",
        "stet",
        None,
        "-10 days",
        "expired",
        None,
    );
    let _hidden = discard(
        &conn,
        "cline private discard",
        "cline",
        None,
        "-1 hour",
        "duplicate",
        None,
    );
    let _visible_public = discard(
        &conn,
        "cline public discard",
        "cline",
        Some("public"),
        "-3 hours",
        "stale",
        None,
    );

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.window.days, 7);
    assert_eq!(out.discard.count, 4);
    assert_eq!(out.discard.by_reason.get("duplicate"), Some(&2));
    assert_eq!(out.discard.by_reason.get("low-value"), Some(&1));
    assert_eq!(out.discard.by_reason.get("stale"), Some(&1));
    assert_eq!(out.discard.by_reason.get("expired"), None);
    assert_eq!(out.discard.sample.len(), 4);
    let first = out
        .discard
        .sample
        .iter()
        .find(|item| item.id == recent)
        .expect("recent sample");
    assert_eq!(first.reason, "duplicate");
    assert_eq!(first.pen, "stet");
    assert_eq!(first.kind, "remember");
    assert_eq!(first.receipt.as_deref(), Some("seen before"));
    assert_eq!(first.relearn_count, 0);
    assert!(first.last_relearned_at.is_none());

    let limited = report(&conn, "stet", 7, 1);
    assert_eq!(limited.discard.count, 4);
    assert_eq!(limited.discard.sample.len(), 1);

    let wide = report(&conn, "stet", 30, 10);
    assert_eq!(wide.discard.count, 5);
    assert_eq!(wide.discard.by_reason.get("expired"), Some(&1));

    let _ = recent;
}

#[test]
fn a_later_remember_matching_a_discard_increments_and_never_reenqueues() {
    let (_dir, conn) = store();
    let first = discard(
        &conn,
        "the gateway is a pod, not a VIP",
        "stet",
        None,
        "-1 hour",
        "duplicate",
        None,
    );
    let second = discard(
        &conn,
        "gateway pod notes",
        "stet",
        None,
        "-2 hours",
        "duplicate",
        None,
    );

    learn(&conn, "unrelated banana fact", None).expect("unrelated");
    let rows: Vec<(i64, Option<String>)> = {
        let mut stmt = conn
            .prepare("SELECT id, last_relearned_at FROM short_term_discard ORDER BY id")
            .expect("prepare");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect()
    };
    assert_eq!(rows, vec![(first, None), (second, None)]);

    learn(&conn, "gateway pod", None).expect("matching remember");
    let queue: i64 = conn
        .query_row("SELECT count(*) FROM short_term", [], |r| r.get(0))
        .expect("queue count");
    assert_eq!(
        queue, 2,
        "a relearning hit must not re-enqueue the discarded item"
    );
    let relearned: Vec<(i64, i64, Option<String>)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, relearn_count, last_relearned_at FROM short_term_discard ORDER BY id",
            )
            .expect("prepare");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect()
    };
    for (id, count, at) in &relearned {
        assert!(*id == first || *id == second);
        assert_eq!(*count, 1);
        assert!(at.is_some());
    }

    learn(&conn, "gateway is a pod", None).expect("second match");
    let first_count: i64 = conn
        .query_row(
            "SELECT relearn_count FROM short_term_discard WHERE id = ?1",
            [first],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(first_count, 2);

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.discard.total_relearned, 4);
    assert_eq!(out.discard.relearned_rows, 2);
    assert_eq!(out.discard.sample[0].relearn_count, 2);
    assert!(out.discard.sample[0].last_relearned_at.is_some());
}

#[test]
fn refused_remembers_do_not_trigger_relearning() {
    let (_dir, conn) = store();
    let id = discard(
        &conn,
        "gateway is a pod",
        "stet",
        None,
        "-1 hour",
        "duplicate",
        None,
    );
    assert!(learn(&conn, "gateway pod", None).is_ok());
    let base: i64 = conn
        .query_row(
            "SELECT relearn_count FROM short_term_discard WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(base, 1);

    assert!(learn(&conn, "gateway pod", Some("bad")).is_err());
    let too_long = format!("gateway pod {}", "x".repeat(250));
    assert!(learn(&conn, &too_long, None).is_err());
    assert!(learn(&conn, "   ", None).is_err());

    let after: i64 = conn
        .query_row(
            "SELECT relearn_count FROM short_term_discard WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(after, base);
}

#[test]
fn refusals_report_histogram_rate_and_visibility() {
    let (_dir, conn) = store();
    learn(&conn, "accepted one", None).expect("accepted 1");
    learn(&conn, "accepted two", None).expect("accepted 2");
    learn(&conn, "accepted three", None).expect("accepted 3");
    assert!(learn(&conn, &"x".repeat(251), None).is_err());
    assert!(learn(&conn, &" ".repeat(120), None).is_err());
    assert!(learn(&conn, "     ", None).is_err());
    assert!(learn(&conn, "", None).is_err());
    conn.execute(
        "INSERT INTO short_term_refusal (pen, size_chars) VALUES ('cline', 260)",
        [],
    )
    .expect("hidden refusal");

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.refusals.count, 5);
    assert_eq!(out.refusals.over_cap_count, 2);
    assert_eq!(out.refusals.accepted_count, 3);
    assert_eq!(out.refusals.by_size_bucket.get("0"), Some(&1));
    assert_eq!(out.refusals.by_size_bucket.get("1-50"), Some(&1));
    assert_eq!(out.refusals.by_size_bucket.get("101-150"), Some(&1));
    assert_eq!(out.refusals.by_size_bucket.get("251+"), Some(&2));
    assert_eq!(out.refusals.by_size_bucket.get("201-250"), Some(&0));
    let rate = out.refusals.rate.expect("rate");
    assert!((rate - 5.0 / 8.0).abs() < 1e-9, "{rate}");
    let over = out.refusals.over_cap_rate.expect("over cap rate");
    assert!((over - 2.0 / 8.0).abs() < 1e-9, "{over}");
}

#[test]
fn refusals_keep_their_text_reason_and_shelf_life_and_report_a_sample() {
    let (_dir, conn) = store();
    let long = "y".repeat(251);
    short_term::learn(
        &conn,
        "gateway-facts",
        std::slice::from_ref(&long),
        &[],
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("over cap");
    let (about, facts, reason, keep_until): (String, String, String, String) = conn
        .query_row(
            "SELECT about, facts, reason, keep_until FROM short_term_refusal",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("refusal row");
    assert_eq!(about, "gateway-facts");
    assert_eq!(facts, serde_json::to_string(&vec![long.clone()]).unwrap());
    assert_eq!(reason, "over_cap");
    assert!(!keep_until.is_empty(), "refusal has a shelf life");

    conn.execute(
        "INSERT INTO short_term_refusal
            (pen, about, facts, size_chars, reason, keep_until)
         VALUES ('stet', 'old', '[\"old\"]', 999, 'over_cap', datetime('now', '-1 hour'))",
        [],
    )
    .expect("expired refusal");

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.refusals.count, 1, "expired refusal is off the shelf");
    assert_eq!(out.refusals.sample.len(), 1);
    assert_eq!(out.refusals.sample[0].about, "gateway-facts");
    assert_eq!(out.refusals.sample[0].facts, vec![long]);
    assert_eq!(out.refusals.sample[0].reason, "over_cap");
    assert_eq!(out.refusals.sample[0].size_chars, 251);
}

#[test]
fn old_discards_relearned_in_the_window_are_counted() {
    let (_dir, conn) = store();
    let _old = discard(
        &conn,
        "gateway is a pod",
        "stet",
        None,
        "-30 days",
        "expired",
        None,
    );
    learn(&conn, "gateway pod", None).expect("relearn");
    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.discard.count, 0);
    assert_eq!(out.discard.total_relearned, 1);
    assert_eq!(out.discard.relearned_rows, 1);
}

#[test]
fn forget_discards_are_not_relearning_or_in_the_discard_queue() {
    let (_dir, conn) = store();
    conn.execute(
        "INSERT INTO short_term_discard
            (information, pen, kind, created, discarded_at, reason)
         VALUES ('gateway is a pod', 'stet', 'forget', datetime('now'), datetime('now'), 'refused')",
        [],
    )
    .expect("forget discard");
    learn(&conn, "gateway pod", None).expect("remember");
    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.discard.total_relearned, 0);
    assert_eq!(out.discard.relearned_rows, 0);
    assert_eq!(out.queue.discarded, 0);
}

#[test]
fn relearning_matches_only_visible_rows_and_all_content_words() {
    let (_dir, conn) = store();
    let hidden = discard(
        &conn,
        "gateway is a pod",
        "cline",
        None,
        "-1 hour",
        "duplicate",
        None,
    );
    let visible = discard(
        &conn,
        "gateway is a pod",
        "stet",
        None,
        "-1 hour",
        "duplicate",
        None,
    );
    learn(&conn, "gateway pod", None).expect("relearn");
    learn(&conn, "unrelated banana fact", None).expect("unrelated");
    let hidden_count: i64 = conn
        .query_row(
            "SELECT relearn_count FROM short_term_discard WHERE id = ?1",
            [hidden],
            |r| r.get(0),
        )
        .expect("hidden count");
    let visible_count: i64 = conn
        .query_row(
            "SELECT relearn_count FROM short_term_discard WHERE id = ?1",
            [visible],
            |r| r.get(0),
        )
        .expect("visible count");
    assert_eq!(hidden_count, 1);
    assert_eq!(visible_count, 1);
}

#[test]
fn latency_percentiles_use_created_to_filed_and_visibility() {
    let (_dir, conn) = store();
    for (seconds, author) in [
        (10, "stet"),
        (20, "stet"),
        (30, "stet"),
        (40, "stet"),
        (1000, "cline"),
    ] {
        conn.execute(
            "INSERT INTO short_term
                (information, pen, kind, created, status, filed_key, resolved_at)
             VALUES ('filed fact', ?1, 'remember',
                     datetime('now', ?2), 'filed', 'some-key', datetime('now'))",
            rusqlite::params![author, format!("-{seconds} seconds")],
        )
        .expect("filed row");
    }

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.latency.filed_count, 5);
    let p50 = out.latency.p50_seconds.expect("p50");
    assert!((28..=31).contains(&p50), "{p50}");
    let p90 = out.latency.p90_seconds.expect("p90");
    assert!((990..=1000).contains(&p90), "{p90}");
}

#[test]
fn queue_summary_excludes_expired_and_counts_singleton_groups() {
    let (_dir, conn) = store();
    let old = enqueue(&conn, "old pending", "stet", None);
    conn.execute(
        "UPDATE short_term SET created = datetime('now', '-100 seconds') WHERE id = ?1",
        [old],
    )
    .expect("age");
    let _recent = enqueue(&conn, "recent pending", "stet", Some("public"));
    let _hidden = enqueue(&conn, "cline pending", "cline", None);
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, status, expiration)
         VALUES ('expired pending', 'stet', 'remember', 'pending', datetime('now', '-1 minute'))",
        [],
    )
    .expect("expired");
    for (information, group_id) in [
        ("grouped a", "group-a"),
        ("grouped b", "group-a"),
        ("grouped c", "group-b"),
    ] {
        conn.execute(
            "INSERT INTO short_term (information, pen, kind, status, group_id)
             VALUES (?1, 'stet', 'remember', 'grouped', ?2)",
            rusqlite::params![information, group_id],
        )
        .expect("grouped");
    }
    discard(
        &conn,
        "discarded old",
        "stet",
        None,
        "-40 days",
        "expired",
        None,
    );

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.queue.pending, 3);
    let age = out.queue.oldest_pending_age_s.expect("age");
    assert!((95..=110).contains(&age), "{age}");
    assert_eq!(out.queue.grouped, 3);
    assert_eq!(out.queue.groups_of_one, 1);
    assert_eq!(out.queue.discarded, 1);
    assert_eq!(out.discard.count, 0, "old discard is outside the window");
}

fn session(dir: &std::path::Path) -> Session {
    let paths = Paths::from_root(dir);
    paths.ensure().expect("store root");
    let cfg = Config {
        model: HASH_MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    };
    cfg.validate().expect("config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn seed_http_identity(dir: &std::path::Path, name: &str, secret: &str) {
    let conn = db::open(&Paths::from_root(dir)).expect("open store");
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id) \
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [name],
    )
    .expect("seed pen");
    conn.execute(
        "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by) \
         SELECT id, ?2, NULL FROM pen WHERE name = ?1",
        rusqlite::params![name, ellmephant::store::credential::digest(secret)],
    )
    .expect("seed credential");
}

async fn call(
    client: &Peer<RoleClient>,
    name: &'static str,
    args: serde_json::Value,
) -> rmcp::model::CallToolResult {
    client
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().expect("object args").clone()),
        )
        .await
        .expect("tool call")
}

fn text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn report_round_trips_over_mcp_and_http() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(dir.path());
    {
        let conn = db::open(&paths).expect("open");
        seed_pens(&conn);
        discard(
            &conn,
            "gateway is a pod",
            "stet",
            None,
            "-1 hour",
            "duplicate",
            None,
        );
        learn(&conn, "gateway pod", None).expect("remember");
        learn(&conn, &"x".repeat(251), None).expect_err("refused");
    }
    seed_http_identity(dir.path(), "stet", "secret");
    let server = MemoryServer::new(session(dir.path())).with_identity("stet");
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
    let client = ().serve(client_io).await.expect("handshake");

    let out = call(&client, "short_term_report", serde_json::json!({})).await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_str(&text(&out)).expect("json");
    assert_eq!(doc["window"]["days"], 7);
    assert_eq!(doc["discard"]["count"], 1);
    assert_eq!(doc["discard"]["total_relearned"], 1);
    assert_eq!(
        doc["discard"]["sample"][0]["information"],
        "gateway is a pod"
    );
    assert_eq!(doc["refusals"]["over_cap_count"], 1);
    assert_eq!(doc["queue"]["pending"], 1);
    handle.abort();

    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir.path()),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    );
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(session(dir.path()))), watch);
    let app = http_router(server, "127.0.0.1", state);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/short-term/report?format=json&days=7&sample_limit=5")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["window"]["days"], 7);
    assert_eq!(doc["discard"]["count"], 1);
    assert_eq!(doc["discard"]["total_relearned"], 1);
    assert_eq!(doc["refusals"]["count"], 1);
    assert_eq!(doc["queue"]["pending"], 1);
}

#[test]
fn counters_structural_actions_cross_subject_flags_hit_rate_and_new_subjects() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(64);
    let key = |k: &str| ellmephant::names::Key::new(k).expect("key");
    let add_mem = |k: &str, body: &str, subject_key: Option<&str>| {
        store::add(
            &conn,
            &Memory {
                key: key(k),
                title: k.to_string(),
                body: body.to_string(),
                subject_key: subject_key.map(str::to_string),
                ..Default::default()
            },
        )
        .expect("add memory");
        common::settle(&conn, &embedder);
    };

    // One split, one rebalance, one merge -> three structural record actions.
    add_mem("parent", "fact one\nfact two", None);
    split(
        &conn,
        &key("parent"),
        vec![
            SplitPart {
                key: key("part-a"),
                title: "A".into(),
                body: "fact one".into(),
                tags: None,
            },
            SplitPart {
                key: key("part-b"),
                title: "B".into(),
                body: "fact two".into(),
                tags: None,
            },
        ],
        None,
    )
    .expect("split");
    add_mem("rebal-from", "keep\nmove me", None);
    add_mem("rebal-to", "target", None);
    rebalance(&conn, &key("rebal-from"), &key("rebal-to"), "move me", None).expect("rebalance");
    add_mem("absorbed", "extra line", None);
    add_mem("survivor", "base line", None);
    links::merge_into(&conn, &key("absorbed"), &key("survivor"), None).expect("merge");

    // Subject exact-hit rate: one hit (existing subject) and one miss.
    add_mem("jane-face", "face facts", Some("jane-doe"));
    conn.execute(
        "UPDATE subject SET created = datetime('now', '-1 hour') WHERE key = 'jane-doe'",
        [],
    )
    .unwrap();
    short_term::learn(
        &conn,
        "jane-doe",
        &["a fact".to_string()],
        &[],
        &[],
        &pen("stet"),
        None,
    )
    .expect("exact hit");
    short_term::learn(
        &conn,
        "miss-subject",
        &["a fact".to_string()],
        &[],
        &[],
        &pen("stet"),
        None,
    )
    .expect("miss");

    // Cross-subject flag: one filed memory received facts from two distinct subject_keys.
    for (sk, fact) in [("alpha", "a fact"), ("beta", "b fact")] {
        conn.execute(
            "INSERT INTO short_term (information, subject_key, facts, pen, kind, status, filed_key, created, resolved_at) \
             VALUES (?1, ?2, ?3, 'stet', 'remember', 'filed', 'survivor', datetime('now', '-30 days'), datetime('now'))",
            rusqlite::params![format!("{sk}\n{fact}"), sk, format!("[\"{fact}\"]")],
        )
        .unwrap();
    }

    let out = report(&conn, "stet", 7, 10);
    assert_eq!(out.counters.splits, 1);
    assert_eq!(out.counters.rebalances, 1);
    assert_eq!(out.counters.merges, 1);
    assert_eq!(out.counters.cross_subject_flags, 1);
    assert_eq!(out.counters.subject_key_exact_hits, 1);
    assert_eq!(out.counters.subject_key_learns, 2);
    assert!(
        (out.counters.subject_key_exact_hit_rate.expect("rate") - 0.5).abs() < 1e-9,
        "{:?}",
        out.counters.subject_key_exact_hit_rate
    );
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(out.counters.new_subjects, subjects);
    assert!(
        (out.counters.new_subjects_per_day - subjects as f64 / 7.0).abs() < 1e-9,
        "{}",
        out.counters.new_subjects_per_day
    );
}
