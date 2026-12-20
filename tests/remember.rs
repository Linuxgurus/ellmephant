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
use ellmephant::names::Pen;
use ellmephant::store::session::Session;
use ellmephant::store::short_term::{self, FLAG_REFUSAL, OVER_CAP_REFUSAL};
use rmcp::model::CallToolRequestParams;
use rmcp::{Peer, RoleClient, ServiceExt};
use rusqlite::Connection;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

fn store() -> Connection {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    std::mem::forget(dir);
    conn
}

fn enable(conn: &Connection, pens: &str) {
    conn.execute(
        "INSERT INTO config (key, value) VALUES ('short_term_enabled_pens', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [pens],
    )
    .expect("enable flag");
}

fn pen(name: &str) -> Pen {
    Pen::new(name).expect("pen")
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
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

fn enable_in_dir(dir: &std::path::Path, pens: &str) {
    let conn = db::open(&Paths::from_root(dir)).expect("open store");
    enable(&conn, pens);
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

#[test]
fn under_cap_enqueues_pending_for_the_pen_and_creates_no_memory_row() {
    let conn = store();
    enable(&conn, "stet");
    let id = short_term::remember(&conn, "the gateway is a pod, not a VIP", &pen("stet"), None)
        .expect("remember");
    let (information, stored_pen, kind, status, expiration, encoded_at, created): (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
    ) = conn
        .query_row(
            "SELECT information, pen, kind, status, expiration, encoded_at, created \
             FROM short_term WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .expect("row");
    assert_eq!(information, "the gateway is a pod, not a VIP");
    assert_eq!(stored_pen, "stet");
    assert_eq!(kind, "remember");
    assert_eq!(status, "pending");
    assert_eq!(expiration, None);
    assert_eq!(encoded_at, None);
    assert!(!created.is_empty());
    assert_eq!(count(&conn, "memory"), 0);
    assert_eq!(count(&conn, "short_term_refusal"), 0);
}

#[test]
fn exact_boundary_250_is_accepted_and_251_refuses_with_sentence_and_refusal_row() {
    let conn = store();
    enable(&conn, "stet");
    let ok = "a".repeat(250);
    let id = short_term::remember(&conn, &ok, &pen("stet"), None).expect("250 accepted");
    assert!(id > 0);

    let too_long = "b".repeat(251);
    let err = short_term::remember(&conn, &too_long, &pen("stet"), None).expect_err("251 refused");
    assert_eq!(format!("{err}"), OVER_CAP_REFUSAL);
    assert_eq!(
        format!("{err}"),
        "too long: remember takes one fact up to 250 characters — split it into facts and send them one at a time"
    );
    assert_eq!(count(&conn, "short_term"), 1);
    let (refusal_pen, size): (String, i64) = conn
        .query_row("SELECT pen, size_chars FROM short_term_refusal", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("refusal row");
    assert_eq!((refusal_pen.as_str(), size), ("stet", 251));
    assert_eq!(count(&conn, "short_term_refusal"), 1);
}

#[test]
fn multibyte_boundary_counts_characters_not_bytes() {
    let conn = store();
    enable(&conn, "stet");
    let ok = "é".repeat(250);
    assert!(ok.len() > 250);
    let id =
        short_term::remember(&conn, &ok, &pen("stet"), None).expect("250 multibyte chars accepted");
    assert!(id > 0);

    let too_long = "é".repeat(251);
    let err = short_term::remember(&conn, &too_long, &pen("stet"), None)
        .expect_err("251 multibyte chars refused");
    assert_eq!(format!("{err}"), OVER_CAP_REFUSAL);
    assert_eq!(count(&conn, "short_term"), 1);
    let (refusal_pen, size): (String, i64) = conn
        .query_row("SELECT pen, size_chars FROM short_term_refusal", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("refusal row");
    assert_eq!((refusal_pen.as_str(), size), ("stet", 251));
    assert_eq!(count(&conn, "short_term_refusal"), 1);
}

#[test]
fn whitespace_only_and_empty_are_refused_and_counted() {
    let conn = store();
    enable(&conn, "stet");
    assert!(short_term::remember(&conn, "   \n\t", &pen("stet"), None).is_err());
    assert!(short_term::remember(&conn, "", &pen("stet"), None).is_err());
    assert_eq!(count(&conn, "short_term"), 0);
    let sizes: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT size_chars FROM short_term_refusal ORDER BY id")
            .expect("prepare");
        stmt.query_map([], |r| r.get(0))
            .expect("query")
            .map(|r| r.expect("size"))
            .collect()
    };
    assert_eq!(sizes, vec![5, 0]);
}

#[test]
fn flag_off_refuses_naming_it_and_flag_on_accepts_only_listed_pens() {
    let conn = store();
    let err = short_term::remember(&conn, "a fact", &pen("stet"), None).expect_err("absent flag");
    assert!(format!("{err}").contains(FLAG_REFUSAL), "{err}");
    assert_eq!(count(&conn, "short_term"), 0);

    enable(&conn, "cline, other");
    let err = short_term::remember(&conn, "a fact", &pen("stet"), None).expect_err("unlisted pen");
    assert!(format!("{err}").contains(FLAG_REFUSAL), "{err}");

    enable(&conn, "cline, stet");
    let id = short_term::remember(&conn, "a fact", &pen("stet"), None).expect("listed pen");
    let stored: String = conn
        .query_row("SELECT pen FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("pen");
    assert_eq!(stored, "stet");
}

#[test]
fn expiration_is_validated_at_enqueue() {
    let conn = store();
    enable(&conn, "stet");
    for bad in ["2027-01-31", "2027-01-31T00:00:00Z", "not-a-time", ""] {
        let err = short_term::remember(&conn, "a fact", &pen("stet"), Some(bad))
            .expect_err("invalid expiration refused");
        assert!(
            format!("{err}").contains("not a UTC timestamp"),
            "{bad:?}: {err}"
        );
    }
    assert_eq!(count(&conn, "short_term"), 0);

    let id = short_term::remember(&conn, "a fact", &pen("stet"), Some("2027-01-31 00:00:00"))
        .expect("valid expiration");
    let stored: Option<String> = conn
        .query_row(
            "SELECT expiration FROM short_term WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("expiration");
    assert_eq!(stored.as_deref(), Some("2027-01-31 00:00:00"));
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
async fn remember_over_mcp_uses_the_identity_pen_and_refuses_an_extra_pen_argument() {
    let dir = tempfile::tempdir().unwrap();
    let server = MemoryServer::new(session(dir.path())).with_identity("stet");
    enable_in_dir(dir.path(), "stet");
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

    let out = call(
        &client,
        "remember",
        serde_json::json!({ "information": "the gateway is a pod" }),
    )
    .await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_str(&text(&out)).expect("json");
    assert_eq!(doc["status"], "pending");
    let id = doc["id"].as_i64().expect("id");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let stored_pen: String = conn
        .query_row("SELECT pen FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored_pen, "stet");

    let forged = call(
        &client,
        "remember",
        serde_json::json!({ "information": "x", "pen": "estate" }),
    )
    .await;
    assert!(forged.is_error.unwrap_or(false), "{}", text(&forged));
    assert_eq!(count(&conn, "short_term_refusal"), 0);

    let too_long = call(
        &client,
        "remember",
        serde_json::json!({ "information": "x".repeat(251) }),
    )
    .await;
    assert!(too_long.is_error.unwrap_or(false), "{}", text(&too_long));
    assert_eq!(count(&conn, "short_term"), 1);
    assert_eq!(count(&conn, "short_term_refusal"), 1);

    handle.abort();
}

#[tokio::test]
async fn remember_over_http_returns_pending_and_uses_the_proven_pen() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(dir.path());
    enable_in_dir(dir.path(), "stet");
    seed_http_identity(dir.path(), "stet", "secret");
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir.path()),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(Some("tok".to_string()));
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(session)), watch);
    let app = http_router(server, "127.0.0.1", state);

    let request = Request::builder()
        .method(Method::POST)
        .uri("/remember?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"information":"the gateway is a pod","expiration":"2027-01-31 00:00:00"}"#,
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "pending");
    let id = doc["id"].as_i64().expect("id");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let (stored_pen, expiration): (String, Option<String>) = conn
        .query_row(
            "SELECT pen, expiration FROM short_term WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored_pen, "stet");
    assert_eq!(expiration.as_deref(), Some("2027-01-31 00:00:00"));

    let too_long = "x".repeat(251);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/remember?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "information": too_long }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains(OVER_CAP_REFUSAL), "{body}");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert_eq!(count(&conn, "short_term"), 1);
    assert_eq!(count(&conn, "short_term_refusal"), 1);
}

fn http_remember_app(dir: &std::path::Path, enabled: Option<&str>) -> axum::Router {
    let session = session(dir);
    if let Some(pens) = enabled {
        enable_in_dir(dir, pens);
    }
    seed_http_identity(dir, "stet", "secret");
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(Some("tok".to_string()));
    let session = Arc::new(Mutex::new(session));
    let server = MemoryServer::with_watch(session, watch);
    http_router(server, "127.0.0.1", state)
}

fn http_remember_request(body: serde_json::Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/remember?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn remember_over_http_refuses_unknown_fields_and_non_string_expiration() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_remember_app(dir.path(), Some("stet"));

    for body in [
        serde_json::json!({ "information": "a fact", "pen": "estate" }),
        serde_json::json!({ "information": "a fact", "extra": true }),
    ] {
        let response = app
            .clone()
            .oneshot(http_remember_request(body))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("unknown field"), "{body}");
    }

    for expiration in [serde_json::json!(123), serde_json::json!(true)] {
        let response = app
            .clone()
            .oneshot(http_remember_request(serde_json::json!({
                "information": "a fact",
                "expiration": expiration,
            })))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("invalid type"), "{body}");
    }

    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert_eq!(count(&conn, "short_term"), 0);
    assert_eq!(count(&conn, "short_term_refusal"), 0);
}

#[tokio::test]
async fn remember_over_http_refuses_when_flag_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_remember_app(dir.path(), None);
    let response = app
        .oneshot(http_remember_request(serde_json::json!({
            "information": "a fact",
        })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains(FLAG_REFUSAL), "{body}");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert_eq!(count(&conn, "short_term"), 0);
    assert_eq!(count(&conn, "short_term_refusal"), 0);
}
