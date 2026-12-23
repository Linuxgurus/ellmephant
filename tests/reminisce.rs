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
use ellmephant::names::{Audience, Key, Pen};
use ellmephant::store::Memory;
use ellmephant::store::audience::Reader;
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

fn read_session(paths: &Paths, pen: Option<&str>) -> Session {
    let cfg = config();
    let spec = Spec::from_config(&cfg, paths);
    let encoder = Encoder::new(spec, cfg.clone());
    encoder.inject(Box::new(HashEmbedder::new(DIM)));
    let reader = match pen {
        Some(name) => Reader::pen(&Pen::new(name).expect("pen")),
        None => Reader::anonymous(),
    };
    Session::read_only_as(paths, cfg, encoder, reader).expect("read session")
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

fn seed_memory_with_audience(
    paths: &Paths,
    key: &str,
    title: &str,
    body: &str,
    author: &str,
    audience: &str,
) {
    let conn = db::open(paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    common::add_now(
        &conn,
        &embedder,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            asserted_by: Some(Pen::new(author).expect("pen")),
            audience: Audience::new(audience).expect("audience"),
            ..Default::default()
        },
    )
    .expect("add memory");
}

fn seed_pen(conn: &Connection, name: &str, parent: Option<&str>) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
        rusqlite::params![name, parent],
    )
    .expect("seed pen");
}

#[test]
fn reminisce_returns_visible_long_term_matches_without_a_short_term_section() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    {
        let conn = db::open(&paths).expect("open");
        seed_pen(&conn, "estate", None);
        seed_pen(&conn, "james", Some("estate"));
        seed_pen(&conn, "stet", Some("estate"));
    }
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "the gateway is a pod behind the service",
    );
    seed_memory_with_audience(
        &paths,
        "secret-note",
        "Secret note",
        "secretword private body",
        "james",
        "pen:james",
    );
    let reply = read_session(&paths, Some("stet")).reminisce("gateway", None);
    assert!(reply.long_term.error.is_none());
    assert!(
        reply.long_term.hits.iter().any(|h| h.key == "gateway-note"),
        "{:?}",
        reply.long_term.hits
    );
    let wire = serde_json::to_value(&reply).expect("json");
    assert!(wire.get("short_term").is_none(), "{wire}");

    let hidden = read_session(&paths, Some("stet")).reminisce("secretword", None);
    assert!(hidden.long_term.error.is_none());
    assert!(
        hidden.long_term.hits.iter().all(|h| h.key != "secret-note"),
        "{:?}",
        hidden.long_term.hits
    );
}

#[test]
fn reminisce_bumps_no_visits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "the gateway is a pod behind the service",
    );
    let conn = db::open(&paths).expect("open");
    let before: i64 = conn
        .query_row("SELECT coalesce(sum(visits), 0) FROM memory", [], |r| {
            r.get(0)
        })
        .expect("visits");
    let _reply = read_session(&paths, Some("stet")).reminisce("gateway", Some(5));
    let after: i64 = conn
        .query_row("SELECT coalesce(sum(visits), 0) FROM memory", [], |r| {
            r.get(0)
        })
        .expect("visits");
    assert_eq!(before, after);
}

async fn call(
    client: &rmcp::Peer<rmcp::RoleClient>,
    name: &'static str,
    args: serde_json::Value,
) -> rmcp::model::CallToolResult {
    use rmcp::model::CallToolRequestParams;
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
async fn http_and_mcp_reminisce_return_long_term_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("paths");
    {
        let conn = db::open(&paths).expect("open");
        seed_pen(&conn, "estate", None);
        seed_pen(&conn, "stet", Some("estate"));
        seed_pen(&conn, "james", Some("estate"));
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by) \
             SELECT id, ?2, NULL FROM pen WHERE name = ?1",
            rusqlite::params!["stet", ellmephant::store::credential::digest("secret")],
        )
        .expect("credential");
    }
    seed_memory(
        &paths,
        "gateway-note",
        "Gateway note",
        "the gateway is a pod behind the service",
    );

    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(paths.clone(), config(), Arc::clone(&watch), Instant::now());
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(open_session(&paths))), watch);
    let app = http_router(server, "127.0.0.1", state);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/reminisce?query=gateway&format=json")
                .header("X-Stet-From", "stet")
                .header("X-Stet-Auth", "secret")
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
    assert!(value.get("short_term").is_none(), "{value}");
    assert_eq!(value["long_term"]["hits"][0]["key"], "gateway-note");

    let server = MemoryServer::new(open_session(&paths)).with_identity("stet");
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let handle = tokio::spawn(async move {
        use rmcp::ServiceExt as _;
        server
            .serve(server_io)
            .await
            .expect("serve")
            .waiting()
            .await
            .expect("wait");
    });
    use rmcp::ServiceExt as _;
    let client = ().serve(client_io).await.expect("handshake");
    let out = call(
        &client,
        "reminisce",
        serde_json::json!({ "query": "gateway" }),
    )
    .await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let value: serde_json::Value = serde_json::from_str(&text(&out)).expect("reply");
    assert!(value.get("short_term").is_none(), "{value}");
    assert_eq!(value["long_term"]["hits"][0]["key"], "gateway-note");
    handle.abort();
}
