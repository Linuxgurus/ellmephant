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
use ellmephant::store::audience::Reader;
use ellmephant::store::session::Session;
use ellmephant::store::short_term_report::{self, DEFAULT_REPORT_DAYS, DEFAULT_SAMPLE_LIMIT};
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
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));";
    conn.execute_batch(sql).expect("seed pens");
}

fn reader(conn: &Connection, name: &str) -> Reader {
    Reader::pen(&Pen::new(name).expect("pen")).in_tree(conn)
}

#[test]
fn an_empty_store_reports_zeros_and_nulls() {
    let (_dir, conn) = store();
    let out = short_term_report::report(
        &conn,
        &reader(&conn, "stet"),
        DEFAULT_REPORT_DAYS,
        DEFAULT_SAMPLE_LIMIT,
    )
    .expect("report");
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
    {
        let conn = db::open(&Paths::from_root(dir.path())).expect("open");
        seed_pens(&conn);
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
    assert_eq!(doc["discard"]["count"], 0);
    assert_eq!(doc["refusals"]["count"], 0);
    assert_eq!(doc["queue"]["pending"], 0);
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
    assert_eq!(doc["discard"]["count"], 0);
    assert_eq!(doc["queue"]["pending"], 0);
}
