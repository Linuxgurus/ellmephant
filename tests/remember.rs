use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::store::session::Session;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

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

fn http_app(dir: &std::path::Path) -> axum::Router {
    let session = Arc::new(Mutex::new(session(dir)));
    seed_http_identity(dir, "stet", "secret");
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(Some("tok".to_string()));
    let server = MemoryServer::with_watch(session, watch);
    http_router(server, "127.0.0.1", state)
}

#[tokio::test]
async fn removed_queue_verbs_are_absent_from_mcp_and_http() {
    let dir = tempfile::tempdir().unwrap();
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
    let listed = client.list_tools(Default::default()).await.expect("list");
    let names: Vec<&str> = listed.tools.iter().map(|t| t.name.as_ref()).collect();
    for removed in [
        "learn",
        "short_term_claim",
        "short_term_group_pull",
        "short_term_group_peek",
        "short_term_group",
        "short_term_neighbours",
        "short_term_receipt",
        "short_term_list",
        "short_term_forget",
    ] {
        assert!(!names.contains(&removed), "{removed} is still advertised");
    }
    let learn = client
        .call_tool(
            CallToolRequestParams::new("learn").with_arguments(
                serde_json::json!({ "about": "gateway", "facts": ["the gateway is a pod"] })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    assert!(learn.is_err(), "learn is still on the router");
    handle.abort();

    let app = http_app(dir.path());
    for (method, path) in [
        (Method::POST, "/learn"),
        (Method::GET, "/short-term"),
        (Method::POST, "/short-term/claim"),
        (Method::POST, "/short-term/group/pull"),
        (Method::GET, "/short-term/group/peek"),
        (Method::GET, "/short-term/group"),
        (Method::GET, "/short-term/neighbours"),
        (Method::POST, "/short-term/receipt"),
        (Method::POST, "/short-term/forget"),
    ] {
        let request = Request::builder()
            .method(method.clone())
            .uri(format!("{path}?format=json"))
            .header(header::AUTHORIZATION, "Bearer tok")
            .header("X-Stet-From", "stet")
            .header("X-Stet-Auth", "secret")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
}

#[tokio::test]
async fn callers_write_directly_through_memory_upsert() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_app(dir.path());
    let long_fact = format!("the gateway is a pod, not a VIP: {}", "x".repeat(300));
    let request = Request::builder()
        .method(Method::POST)
        .uri("/memory?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({
                "key": "gateway",
                "title": "Gateway",
                "body": long_fact,
                "tags": ["k8s", "network"],
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "created");
    assert_eq!(doc["key"], "gateway");

    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let body: String = conn
        .query_row("SELECT body FROM memory WHERE key = 'gateway'", [], |r| {
            r.get(0)
        })
        .expect("stored");
    assert_eq!(body, long_fact);
    for table in [
        "short_term",
        "short_term_discard",
        "short_term_refusal",
        "short_term_relearn",
        "short_term_fts",
        "short_term_discard_fts",
        "short_term_vec",
    ] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("schema");
        assert_eq!(n, 0, "{table} must be gone");
    }
}
