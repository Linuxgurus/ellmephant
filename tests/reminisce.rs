use crate::common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::{Embedder as _, HashEmbedder};
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::names::Key;
use ellmephant::store::Memory;
use ellmephant::store::reminisce::{DEFAULT_LIMIT, Reply};
use ellmephant::store::session::{Encoder, Session};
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

fn read_session(paths: &Paths, _pen: Option<&str>) -> Session {
    let cfg = config();
    let spec = Spec::from_config(&cfg, paths);
    let encoder = Encoder::new(spec, cfg.clone());
    encoder.inject(Box::new(HashEmbedder::new(DIM)));
    Session::read_only(paths, cfg, encoder).expect("read session")
}

fn enqueue(
    conn: &Connection,
    information: &str,
    pen: &str,
    _audience: Option<&str>,
    status: &str,
    expiration: Option<&str>,
) -> i64 {
    conn.execute(
        "INSERT INTO short_term (information, pen, status, expiration)
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![information, pen, status, expiration],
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

#[test]
fn matching_short_term_item_is_found_and_marked_provisional() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    let id = enqueue(&conn, "the gateway is a pod", "stet", None, "pending", None);
    enqueue(&conn, "unrelated queue item", "stet", None, "pending", None);
    let grouped = enqueue(&conn, "gateway grouped item", "stet", None, "grouped", None);
    enqueue(&conn, "gateway filed item", "stet", None, "filed", None);

    let reply = read_session(&paths, Some("stet")).reminisce("gateway", DEFAULT_LIMIT, None);
    assert!(reply.short_term.error.is_none());
    let ids: Vec<i64> = reply.short_term.items.iter().map(|i| i.id).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&id));
    assert!(ids.contains(&grouped));
    assert!(
        !reply
            .short_term
            .items
            .iter()
            .any(|i| i.information.contains("filed"))
    );
    let item = reply
        .short_term
        .items
        .iter()
        .find(|i| i.id == id)
        .expect("matching item");
    assert_eq!(item.information, "the gateway is a pod");
    assert!(!item.created.is_empty());
    assert_eq!(item.expiration, None);
    assert_eq!(item.status, "pending");
    assert_eq!(item.pen, "stet");
    assert!(item.provisional);
}

#[test]
fn short_term_semantic_hits_arrive_through_reminisce() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    let lexical = enqueue(
        &conn,
        "gateway dispatch",
        "stet",
        Some("public"),
        "pending",
        None,
    );
    let embedder = HashEmbedder::new(DIM);
    let query_vector = embedder.embed_one("gateway").expect("embed query");
    let semantic_word = (0..10_000)
        .map(|i| format!("semantic{i}"))
        .find(|candidate| embedder.embed_one(candidate).expect("embed candidate") == query_vector)
        .expect("hash collision in 64 dimensions");
    let semantic_only = enqueue(
        &conn,
        &semantic_word,
        "stet",
        Some("public"),
        "pending",
        None,
    );
    assert!(
        ellmephant::store::short_term_vec::encode_one(&conn, &embedder, lexical)
            .expect("encode lexical row")
    );
    assert!(
        ellmephant::store::short_term_vec::encode_one(&conn, &embedder, semantic_only)
            .expect("encode semantic row")
    );

    let query = "gateway";
    let lexical_items =
        ellmephant::store::reminisce::short_term(&conn, query, DEFAULT_LIMIT).expect("lexical leg");
    let lexical_ids: Vec<i64> = lexical_items.iter().map(|item| item.id).collect();
    assert_eq!(
        lexical_ids,
        vec![lexical],
        "the semantic-only row is absent from the lexical leg"
    );

    let reply = read_session(&paths, Some("stet")).reminisce(query, DEFAULT_LIMIT, None);
    assert!(
        reply.short_term.error.is_none(),
        "{:?}",
        reply.short_term.error
    );
    let ids: Vec<i64> = reply.short_term.items.iter().map(|item| item.id).collect();
    assert!(ids.contains(&semantic_only), "{ids:?}");
    assert!(ids.contains(&lexical), "{ids:?}");
    assert_eq!(
        ids.iter().filter(|&&id| id == lexical).count(),
        1,
        "a hit on both legs is returned once"
    );
    assert!(reply.short_term.items.iter().all(|item| item.provisional));
}

#[test]
fn expired_items_are_excluded_and_future_expiration_is_included() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "widget expired",
        "stet",
        None,
        "pending",
        Some("2000-01-01 00:00:00"),
    );
    let future = enqueue(
        &conn,
        "widget future",
        "stet",
        None,
        "pending",
        Some("2999-01-01 00:00:00"),
    );

    let reply = read_session(&paths, Some("stet")).reminisce("widget", DEFAULT_LIMIT, None);
    let ids: Vec<i64> = reply.short_term.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![future]);
}

#[test]
fn long_term_memory_appears_after_short_term_section() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "gateway is a pod behind the service",
    );
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "gateway unfiled observation",
        "stet",
        None,
        "pending",
        None,
    );

    let reply = read_session(&paths, Some("stet")).reminisce("gateway", DEFAULT_LIMIT, None);
    assert!(reply.short_term.error.is_none());
    assert_eq!(reply.short_term.items.len(), 1);
    assert!(reply.short_term.items[0].provisional);
    assert!(reply.long_term.error.is_none());
    assert!(
        reply.long_term.hits.iter().any(|h| h.key == "gateway-note"),
        "{:?}",
        reply.long_term.hits
    );
    let wire = serde_json::to_string(&reply).expect("json");
    let short_pos = wire.find("\"short_term\"").expect("short_term field");
    let long_pos = wire.find("\"long_term\"").expect("long_term field");
    assert!(short_pos < long_pos, "{wire}");
}

#[test]
fn hyphen_and_colon_queries_match_short_term_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    seed_memory(
        &paths,
        "widget-note",
        "Widget note",
        "widget facts live here",
    );
    let conn = db::open(&paths).expect("open");
    let id = enqueue(
        &conn,
        "short-term lookup failed: widget pending item",
        "stet",
        None,
        "pending",
        None,
    );

    for query in ["short-term", "failed:widget", "\"widget", "** ::: ---"] {
        let reply = read_session(&paths, Some("stet")).reminisce(query, DEFAULT_LIMIT, None);
        assert!(
            reply.short_term.error.is_none(),
            "query {query:?} errored: {:?}",
            reply.short_term.error
        );
        assert!(reply.long_term.error.is_none());
    }
    for query in ["short-term", "failed:widget", "\"widget"] {
        let reply = read_session(&paths, Some("stet")).reminisce(query, DEFAULT_LIMIT, None);
        let ids: Vec<i64> = reply.short_term.items.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![id], "query {query:?}");
    }
    let punctuation_only =
        read_session(&paths, Some("stet")).reminisce("** ::: ---", DEFAULT_LIMIT, None);
    assert!(punctuation_only.short_term.items.is_empty());
}

#[test]
fn clean_no_match_is_empty_with_no_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    enqueue(&conn, "unrelated queue item", "stet", None, "pending", None);

    let reply = read_session(&paths, Some("stet")).reminisce("zanzibarunique", DEFAULT_LIMIT, None);
    assert!(reply.short_term.items.is_empty());
    assert!(reply.short_term.error.is_none());
    assert!(reply.long_term.hits.is_empty());
    assert!(reply.long_term.error.is_none());
}

#[test]
fn short_term_default_limit_is_ten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    for i in 0..12 {
        enqueue(
            &conn,
            &format!("bulkqueue item number {i}"),
            "stet",
            None,
            "pending",
            None,
        );
    }

    let reply = read_session(&paths, Some("stet")).reminisce("bulkqueue", DEFAULT_LIMIT, None);
    assert!(reply.short_term.error.is_none());
    assert_eq!(reply.short_term.items.len(), DEFAULT_LIMIT);
    assert_eq!(reply.short_term.items.len(), 10);
}

#[test]
fn reminisce_bumps_no_visits_and_writes_no_audit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "gateway is a pod behind the service",
    );
    let conn = db::open(&paths).expect("open");
    enqueue(
        &conn,
        "gateway unfiled observation",
        "stet",
        None,
        "pending",
        None,
    );
    let before_visits: i64 = conn
        .query_row(
            "SELECT visits FROM memory WHERE key = 'gateway-note'",
            [],
            |r| r.get(0),
        )
        .expect("visits");
    assert_eq!(before_visits, 0);

    let reply = read_session(&paths, Some("stet")).reminisce("gateway", DEFAULT_LIMIT, Some(5));
    assert!(reply.long_term.error.is_none());
    assert!(!reply.long_term.hits.is_empty());

    let after_visits: i64 = conn
        .query_row(
            "SELECT visits FROM memory WHERE key = 'gateway-note'",
            [],
            |r| r.get(0),
        )
        .expect("visits after");
    assert_eq!(after_visits, before_visits);
}

#[tokio::test]
async fn http_reminisce_returns_sections_with_provisional_items() {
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
                .uri("/reminisce?query=gateway&format=json")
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
    assert!(value["short_term"]["error"].is_null());
    assert_eq!(value["short_term"]["items"][0]["provisional"], true);
    assert_eq!(
        value["short_term"]["items"][0]["information"],
        "gateway public pending"
    );
    assert!(value["long_term"]["error"].is_null());
    assert!(value["long_term"]["hits"].is_array());
}

#[tokio::test]
async fn http_reminisce_rejects_zero_limit() {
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
                .uri("/reminisce?query=gateway&limit=0&format=json")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert!(
        value["error"]
            .as_str()
            .is_some_and(|message| message.contains("limit")),
        "{value}"
    );
}

#[tokio::test]
async fn mcp_reminisce_returns_sections_and_default_limit() {
    use rmcp::ServiceExt as _;
    use rmcp::model::CallToolRequestParams;

    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    let conn = db::open(&paths).expect("open");
    for i in 0..12 {
        enqueue(
            &conn,
            &format!("mcpqueue item number {i}"),
            "stet",
            None,
            "pending",
            None,
        );
    }
    seed_memory(
        &paths,
        "mcpqueue-note",
        "Mcpqueue note",
        "mcpqueue long-term memory",
    );

    let server = MemoryServer::new(open_session(&paths)).with_identity("stet");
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
            CallToolRequestParams::new("reminisce").with_arguments(
                serde_json::json!({ "query": "mcpqueue" })
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await
        .expect("call tool");
    let text = result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("text");
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(value["short_term"]["items"].as_array().unwrap().len(), 10);
    assert_eq!(value["short_term"]["items"][0]["provisional"], true);
    assert!(
        value["long_term"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["key"] == "mcpqueue-note")
    );
}

#[test]
fn reply_serializes_both_sections() {
    let reply = Reply {
        short_term: ellmephant::store::reminisce::ShortTermLeg {
            items: Vec::new(),
            error: None,
        },
        long_term: ellmephant::store::reminisce::LongTermLeg {
            hits: Vec::new(),
            error: None,
        },
    };
    let value = serde_json::to_value(&reply).expect("json");
    assert!(value["short_term"]["error"].is_null());
    assert!(value["long_term"]["error"].is_null());
}
