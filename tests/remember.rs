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
use ellmephant::store::short_term::{self, OVER_CAP_REFUSAL};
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

fn pen(name: &str) -> Pen {
    Pen::new(name).expect("pen")
}

fn learn(
    conn: &Connection,
    about: &str,
    facts: &[&str],
    tags: &[&str],
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<i64, ellmephant::Error> {
    let facts: Vec<String> = facts.iter().map(|f| (*f).to_string()).collect();
    let tags: Vec<String> = tags.iter().map(|t| (*t).to_string()).collect();
    short_term::learn(conn, about, &facts, &tags, &[], pen, expiration)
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
    let id = learn(
        &conn,
        "gateway",
        &["the gateway is a pod, not a VIP"],
        &["K8s", "network"],
        &pen("stet"),
        None,
    )
    .expect("learn");
    let (information, about, facts, tags): (String, String, String, String) = conn
        .query_row(
            "SELECT information, about, facts, tags FROM short_term WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("row");
    let (stored_pen, kind, status, expiration, encoded_at, created): (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
    ) = conn
        .query_row(
            "SELECT pen, kind, status, expiration, encoded_at, created \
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
                ))
            },
        )
        .expect("row");
    assert_eq!(information, "gateway\nthe gateway is a pod, not a VIP");
    assert_eq!(about, "gateway");
    assert_eq!(facts, "[\"the gateway is a pod, not a VIP\"]");
    assert_eq!(tags, "[\"k8s\",\"network\"]");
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
fn learned_items_default_to_public_audience() {
    let conn = store();
    let id = learn(&conn, "thing", &["a fact"], &[], &pen("cline"), None).expect("learn");
    let audience: Option<String> = conn
        .query_row("SELECT audience FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("audience");
    assert_eq!(audience.as_deref(), Some("public"));
}

#[test]
fn exact_boundary_250_is_accepted_and_251_refuses_with_sentence_and_refusal_row() {
    let conn = store();
    let ok = "a".repeat(250);
    let id = learn(&conn, "fact", &[&ok], &[], &pen("stet"), None).expect("250 accepted");
    assert!(id > 0);

    let too_long = "b".repeat(251);
    let err = learn(&conn, "fact", &[&too_long], &[], &pen("stet"), None).expect_err("251 refused");
    assert_eq!(format!("{err}"), OVER_CAP_REFUSAL);
    assert_eq!(
        format!("{err}"),
        "too long: learn takes facts up to 250 characters each — split the long fact and send the facts one at a time"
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
    let ok = "é".repeat(250);
    assert!(ok.len() > 250);
    let id = learn(&conn, "fact", &[&ok], &[], &pen("stet"), None)
        .expect("250 multibyte chars accepted");
    assert!(id > 0);

    let too_long = "é".repeat(251);
    let err = learn(&conn, "fact", &[&too_long], &[], &pen("stet"), None)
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
    assert!(learn(&conn, "fact", &["   \n\t"], &[], &pen("stet"), None).is_err());
    assert!(learn(&conn, "fact", &[], &[], &pen("stet"), None).is_err());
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
fn any_pen_may_learn_without_a_config_flag() {
    let conn = store();
    for name in ["stet", "cline", "estate"] {
        let id = learn(&conn, "thing", &["a fact"], &[], &pen(name), None).expect("learn");
        let stored: String = conn
            .query_row("SELECT pen FROM short_term WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .expect("pen");
        assert_eq!(stored, name);
    }
}

#[test]
fn expiration_is_validated_at_enqueue() {
    let conn = store();
    for bad in ["2027-01-31", "2027-01-31T00:00:00Z", "not-a-time", ""] {
        let err = learn(&conn, "thing", &["a fact"], &[], &pen("stet"), Some(bad))
            .expect_err("invalid expiration refused");
        assert!(
            format!("{err}").contains("not a UTC timestamp"),
            "{bad:?}: {err}"
        );
    }
    assert_eq!(count(&conn, "short_term"), 0);

    let id = learn(
        &conn,
        "thing",
        &["a fact"],
        &[],
        &pen("stet"),
        Some("2027-01-31 00:00:00"),
    )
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
async fn learn_over_mcp_uses_the_identity_pen_and_refuses_an_extra_pen_argument() {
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

    let out = call(
        &client,
        "learn",
        serde_json::json!({ "about": "gateway", "facts": ["the gateway is a pod"] }),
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
        "learn",
        serde_json::json!({ "about": "gateway", "facts": ["x"], "pen": "estate" }),
    )
    .await;
    assert!(forged.is_error.unwrap_or(false), "{}", text(&forged));
    assert_eq!(count(&conn, "short_term_refusal"), 0);

    let too_long = call(
        &client,
        "learn",
        serde_json::json!({ "about": "gateway", "facts": ["x".repeat(251)] }),
    )
    .await;
    assert!(too_long.is_error.unwrap_or(false), "{}", text(&too_long));
    assert_eq!(count(&conn, "short_term"), 1);
    assert_eq!(count(&conn, "short_term_refusal"), 1);

    handle.abort();
}

#[tokio::test]
async fn learn_over_http_returns_pending_and_uses_the_proven_pen() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(dir.path());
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
        .uri("/learn?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"about":"gateway","facts":["the gateway is a pod"],"tags":["K8s"],"affects":["gateway-public","gateway-public"],"expiration":"2027-01-31 00:00:00"}"#,
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "pending");
    let id = doc["id"].as_i64().expect("id");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let (stored_pen, about, facts, tags, affects, expiration): (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
    ) = conn
        .query_row(
            "SELECT pen, about, facts, tags, affects, expiration FROM short_term WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(stored_pen, "stet");
    assert_eq!(about, "gateway");
    assert_eq!(facts, "[\"the gateway is a pod\"]");
    assert_eq!(tags, "[\"k8s\"]");
    assert_eq!(affects, "[\"gateway-public\"]");
    assert_eq!(expiration.as_deref(), Some("2027-01-31 00:00:00"));

    let too_long = "x".repeat(251);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/learn?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "about": "gateway", "facts": [too_long] }).to_string(),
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

#[tokio::test]
async fn learn_over_http_accepts_newline_string_facts_and_normalises_tags() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_remember_app(dir.path());
    let response = app
        .oneshot(http_remember_request(serde_json::json!({
            "about": "  gateway  ",
            "facts": "the gateway is a pod\n  it is reached by name  \n",
            "tags": ["My Tag", " my-tag ", "k8s"],
        })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let (about, facts, tags): (String, String, String) = conn
        .query_row(
            "SELECT about, facts, tags FROM short_term ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!(about, "gateway");
    assert_eq!(
        facts,
        "[\"the gateway is a pod\",\"it is reached by name\"]"
    );
    assert_eq!(tags, "[\"my-tag\",\"k8s\"]");
}

#[test]
fn learn_affects_are_deduped_and_bad_keys_or_too_many_are_refused() {
    let conn = store();
    let facts = vec!["a fact".to_string()];
    let id = short_term::learn(
        &conn,
        "thing",
        &facts,
        &[],
        &[
            "gateway-public".to_string(),
            " gateway-public ".to_string(),
            "other-key".to_string(),
        ],
        &pen("stet"),
        None,
    )
    .expect("learn with affects");
    let stored: String = conn
        .query_row("SELECT affects FROM short_term WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("affects");
    assert_eq!(stored, "[\"gateway-public\",\"other-key\"]");

    let err = short_term::learn(
        &conn,
        "thing",
        &facts,
        &[],
        &["Not A Key".to_string()],
        &pen("stet"),
        None,
    )
    .expect_err("bad affects key");
    assert!(format!("{err}").contains("not a key"), "{err}");

    let many: Vec<String> = (0..17).map(|i| format!("key-{i}")).collect();
    let err = short_term::learn(&conn, "thing", &facts, &[], &many, &pen("stet"), None)
        .expect_err("too many affects");
    assert!(format!("{err}").contains("too many affects"), "{err}");
    assert_eq!(count(&conn, "short_term"), 1);
}

#[test]
fn learn_requires_about_and_rejects_long_about_and_bad_tags() {
    let conn = store();
    let err =
        learn(&conn, "   ", &["a fact"], &[], &pen("stet"), None).expect_err("about required");
    assert!(format!("{err}").contains("about is required"), "{err}");
    let err = learn(
        &conn,
        &"a".repeat(201),
        &["a fact"],
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("long about");
    assert!(format!("{err}").contains("about is too long"), "{err}");
    let err = learn(&conn, "thing", &["a fact"], &[""], &pen("stet"), None).expect_err("empty tag");
    assert!(format!("{err}").contains("tags must be non-empty"), "{err}");
    let many: Vec<String> = (0..9).map(|i| format!("t{i}")).collect();
    let err = short_term::learn(
        &conn,
        "thing",
        &["a fact".to_string()],
        &many,
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("too many tags");
    assert!(format!("{err}").contains("too many tags"), "{err}");
    assert_eq!(count(&conn, "short_term"), 0);
}

fn http_remember_app(dir: &std::path::Path) -> axum::Router {
    let session = session(dir);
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
        .uri("/learn?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn learn_over_http_refuses_unknown_fields_and_non_string_expiration() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_remember_app(dir.path());

    for body in [
        serde_json::json!({ "about": "thing", "facts": ["a fact"], "pen": "estate" }),
        serde_json::json!({ "about": "thing", "facts": ["a fact"], "extra": true }),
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
                "about": "thing",
                "facts": ["a fact"],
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
async fn learn_over_http_accepts_without_a_config_flag() {
    let dir = tempfile::tempdir().unwrap();
    let app = http_remember_app(dir.path());
    let response = app
        .oneshot(http_remember_request(serde_json::json!({
            "about": "thing",
            "facts": ["a fact"],
        })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert_eq!(count(&conn, "short_term"), 1);
}
