mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::names::Key;
use ellmephant::store::Memory;
use ellmephant::store::session::Session;
use rusqlite::Connection;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

fn config() -> Config {
    Config {
        model: HASH_MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    }
}

fn open_session(paths: &Paths) -> Session {
    let cfg = config();
    let spec = Spec::from_config(&cfg, paths);
    Session::open(paths.clone(), cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn enqueue(
    conn: &Connection,
    information: &str,
    pen: &str,
    audience: Option<&str>,
    status: &str,
    expiration: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, audience, status, expiration)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![information, pen, audience, status, expiration],
    )
    .expect("enqueue");
    conn.last_insert_rowid()
}

fn seed_memory(paths: &Paths, key: &str, title: &str, body: &str) {
    let conn = db::open(paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    common::add_now(
        &conn,
        &embedder,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            ..Default::default()
        },
    )
    .expect("add memory");
}

async fn mcp_search(paths: &Paths, pen: &str, args: serde_json::Value) -> serde_json::Value {
    use rmcp::ServiceExt as _;
    use rmcp::model::CallToolRequestParams;

    let server = MemoryServer::new(open_session(paths)).with_identity(pen);
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        server
            .serve(server_io)
            .await
            .expect("serve")
            .waiting()
            .await
            .expect("wait");
    });
    let client = ().serve(client_io).await.expect("handshake");
    let result = client
        .call_tool(
            CallToolRequestParams::new("memory_search")
                .with_arguments(args.as_object().expect("object").clone()),
        )
        .await
        .expect("call tool");
    let text = result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("text");
    serde_json::from_str(&text).expect("json")
}

#[tokio::test]
async fn mcp_memory_search_includes_provisional_short_term_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "gateway unfiled observation",
        "stet",
        Some("public"),
        "pending",
        None,
    );
    enqueue(
        &conn,
        "gateway filed item",
        "stet",
        Some("public"),
        "filed",
        None,
    );
    enqueue(
        &conn,
        "unrelated pending item",
        "stet",
        Some("public"),
        "pending",
        None,
    );
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "gateway is a pod behind the service",
    );

    let value = mcp_search(
        &paths,
        "stet",
        serde_json::json!({ "query": "gateway", "fields": ["title"] }),
    )
    .await;
    assert!(value["short_term"]["error"].is_null(), "{value}");
    let items = value["short_term"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{value}");
    assert_eq!(items[0]["information"], "gateway unfiled observation");
    assert_eq!(items[0]["provisional"], true);
    assert!(
        value["hits"]
            .as_array()
            .expect("hits")
            .iter()
            .any(|hit| hit.get(0) == Some(&serde_json::json!("gateway-note"))),
        "{value}"
    );

    let unrelated = mcp_search(
        &paths,
        "stet",
        serde_json::json!({ "query": "zanzibarunique" }),
    )
    .await;
    assert!(
        unrelated.get("short_term").is_none(),
        "no matching short-term items means no section: {unrelated}"
    );
}

#[tokio::test]
async fn memory_search_short_term_is_reader_scoped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "secretword james observation",
        "james",
        None,
        "pending",
        None,
    );
    enqueue(
        &conn,
        "secretword stet observation",
        "stet",
        None,
        "pending",
        None,
    );

    let stet = mcp_search(&paths, "stet", serde_json::json!({ "query": "secretword" })).await;
    let stet_items = stet["short_term"]["items"].as_array().expect("items");
    assert_eq!(stet_items.len(), 1, "{stet}");
    assert_eq!(stet_items[0]["information"], "secretword stet observation");

    let james = mcp_search(
        &paths,
        "james",
        serde_json::json!({ "query": "secretword" }),
    )
    .await;
    let james_items = james["short_term"]["items"].as_array().expect("items");
    assert_eq!(james_items.len(), 1, "{james}");
    assert_eq!(
        james_items[0]["information"],
        "secretword james observation"
    );
}

#[tokio::test]
async fn key_and_pattern_searches_skip_short_term_lookup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "gateway public pending",
        "stet",
        Some("public"),
        "pending",
        None,
    );
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "gateway is a pod behind the service",
    );

    let by_key = mcp_search(&paths, "stet", serde_json::json!({ "key": "gateway-note" })).await;
    assert!(
        by_key.get("short_term").is_none(),
        "exact-key search skips short-term: {by_key}"
    );

    let by_pattern = mcp_search(&paths, "stet", serde_json::json!({ "pattern": "gateway" })).await;
    assert!(
        by_pattern.get("short_term").is_none(),
        "textless pattern search skips short-term: {by_pattern}"
    );
}

#[tokio::test]
async fn http_memory_search_includes_short_term_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "gateway public pending",
        "stet",
        Some("public"),
        "pending",
        None,
    );

    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(paths.clone(), config(), Arc::clone(&watch), Instant::now());
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(open_session(&paths))), watch);
    let app = http_router(server, "127.0.0.1", state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/search?q=gateway&format=json")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["short_term"]["items"][0]["provisional"], true);
    assert_eq!(
        value["short_term"]["items"][0]["information"],
        "gateway public pending"
    );
}

#[tokio::test]
async fn mcp_memory_search_accepts_hyphenated_and_colon_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    let id = enqueue(
        &conn,
        "short-term lookup failed: gateway pending",
        "stet",
        Some("public"),
        "pending",
        None,
    );

    for query in ["short-term", "failed:gateway"] {
        let value = mcp_search(&paths, "stet", serde_json::json!({ "query": query })).await;
        assert!(value["short_term"]["error"].is_null(), "{query}: {value}");
        let items = value["short_term"]["items"].as_array().expect("items");
        assert_eq!(items.len(), 1, "{query}: {value}");
        assert_eq!(items[0]["id"], id, "{query}: {value}");
    }
}
