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
) -> Result<Vec<i64>, ellmephant::Error> {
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
    let ids = learn(
        &conn,
        "gateway",
        &["the gateway is a pod, not a VIP"],
        &["K8s", "network"],
        &pen("stet"),
        None,
    )
    .expect("learn");
    assert_eq!(ids.len(), 1);
    let id = ids[0];
    let (information, subject_key, facts, tags): (String, String, String, String) = conn
        .query_row(
            "SELECT information, subject_key, facts, tags FROM short_term WHERE id = ?1",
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
    assert_eq!(subject_key, "gateway");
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
fn exact_boundary_250_is_accepted_and_251_refuses_with_sentence_and_refusal_row() {
    let conn = store();
    let ok = "a".repeat(250);
    let ids = learn(&conn, "fact", &[&ok], &[], &pen("stet"), None).expect("250 accepted");
    assert_eq!(ids.len(), 1);
    assert!(ids[0] > 0);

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
    let ids = learn(&conn, "fact", &[&ok], &[], &pen("stet"), None)
        .expect("250 multibyte chars accepted");
    assert_eq!(ids.len(), 1);
    assert!(ids[0] > 0);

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
        let ids = learn(&conn, "thing", &["a fact"], &[], &pen(name), None).expect("learn");
        let stored: String = conn
            .query_row("SELECT pen FROM short_term WHERE id = ?1", [ids[0]], |r| {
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

    let ids = learn(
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
            [ids[0]],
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
        serde_json::json!({ "subject_key": "gateway", "facts": ["the gateway is a pod"] }),
    )
    .await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_str(&text(&out)).expect("json");
    assert_eq!(doc["status"], "pending");
    let ids = doc["ids"].as_array().expect("ids");
    assert_eq!(ids.len(), 1);
    let id = ids[0].as_i64().expect("id");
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
        serde_json::json!({ "subject_key": "gateway", "facts": ["x"], "pen": "estate" }),
    )
    .await;
    assert!(forged.is_error.unwrap_or(false), "{}", text(&forged));
    assert_eq!(count(&conn, "short_term_refusal"), 0);

    let too_long = call(
        &client,
        "learn",
        serde_json::json!({ "subject_key": "gateway", "facts": ["x".repeat(251)] }),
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
            r#"{"subject_key":"gateway","facts":["the gateway is a pod"],"tags":["K8s"],"affects":["gateway-public","gateway-public"],"expiration":"2027-01-31 00:00:00"}"#,
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "pending");
    let ids = doc["ids"].as_array().expect("ids");
    assert_eq!(ids.len(), 1);
    let id = ids[0].as_i64().expect("id");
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
            "SELECT pen, subject_key, facts, tags, affects, expiration FROM short_term WHERE id = ?1",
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
            serde_json::json!({ "subject_key": "gateway", "facts": [too_long] }).to_string(),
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
            "subject_key": "  Gateway  ",
            "facts": "the gateway is a pod\n  it is reached by name  \n",
            "tags": ["My Tag", " my-tag ", "k8s"],
        })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT subject_key, facts, tags FROM short_term ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(rows.len(), 2, "one short-term row per fact");
    for (subject_key, facts, tags) in &rows {
        assert_eq!(subject_key, "gateway");
        assert_eq!(tags, "[\"my-tag\",\"k8s\"]");
        assert!(
            facts == "[\"the gateway is a pod\"]" || facts == "[\"it is reached by name\"]",
            "{facts}"
        );
    }
}

#[test]
fn learn_affects_are_deduped_and_bad_keys_or_too_many_are_refused() {
    let conn = store();
    let facts = vec!["a fact".to_string()];
    let ids = short_term::learn(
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
        .query_row(
            "SELECT affects FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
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
fn learn_requires_subject_key_and_rejects_bad_shape_long_key_and_bad_tags() {
    let conn = store();
    let err = learn(&conn, "   ", &["a fact"], &[], &pen("stet"), None)
        .expect_err("subject_key required");
    assert!(
        format!("{err}").contains("subject_key is required"),
        "{err}"
    );
    let err = learn(
        &conn,
        &"a".repeat(101),
        &["a fact"],
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("long new key");
    assert!(
        format!("{err}").contains("subject_key is too long"),
        "{err}"
    );
    let err = learn(
        &conn,
        "Bin / Cold Shelf",
        &["a fact"],
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("slug refusal");
    assert!(
        format!("{err}").contains("pass the subject's key; if new, a short slug like jane-doe"),
        "{err}"
    );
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
    let reasons: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT reason FROM short_term_refusal ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        reasons,
        vec![
            "subject_key_required",
            "subject_key_too_long",
            "subject_key_invalid"
        ]
    );
}

#[test]
fn subject_key_exact_hit_sets_subject_id_and_miss_stays_null() {
    let conn = store();
    conn.execute("INSERT INTO subject (key) VALUES ('jane-doe')", [])
        .unwrap();
    let subject_id: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'jane-doe'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let ids = learn(&conn, "jane-doe", &["a fact"], &[], &pen("stet"), None).expect("hit");
    let stored: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, Some(subject_id));

    let ids = learn(&conn, "new-subject", &["a fact"], &[], &pen("stet"), None).expect("miss");
    let stored: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, None);
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(subjects, 1, "learn never mints a subject");
}

#[test]
fn subject_key_reuses_existing_long_or_legacy_memory_key_and_attaches_its_subject() {
    let conn = store();
    // Reuse of an existing >100-char subject key is accepted (raw exact lookup first).
    let long = "l".repeat(105);
    conn.execute("INSERT INTO subject (key) VALUES (?1)", [&long])
        .unwrap();
    let subject_id: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = ?1", [&long], |r| {
            r.get(0)
        })
        .unwrap();
    let ids = learn(&conn, &long, &["a fact"], &[], &pen("stet"), None)
        .expect("existing long key reused");
    let stored: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, Some(subject_id));

    // A legacy memory key: accepted as-is even with shape/length it would refuse when new.
    let legacy = "Legacy / Memory Key";
    conn.execute(
        "INSERT INTO memory (key, title, body) VALUES (?1, 'Legacy', 'body')",
        [legacy],
    )
    .unwrap();
    let ids = learn(&conn, legacy, &["a fact"], &[], &pen("stet"), None)
        .expect("legacy memory key reused");
    let stored_key: String = conn
        .query_row(
            "SELECT subject_key FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_key, legacy);
    let stored_subject: Option<i64> = conn
        .query_row(
            "SELECT subject_id FROM short_term WHERE id = ?1",
            [ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        stored_subject, None,
        "legacy memory subject_id null -> backfill-on-touch at filing"
    );
}

#[test]
fn learn_fans_out_one_row_per_fact_and_returns_all_ids_or_nothing() {
    let conn = store();
    let ids = learn(
        &conn,
        "jane-doe",
        &["fact one", "fact two", "fact three"],
        &["tag"],
        &pen("stet"),
        None,
    )
    .expect("three facts");
    assert_eq!(ids.len(), 3);
    for (idx, fact) in ["fact one", "fact two", "fact three"].iter().enumerate() {
        let (information, subject_key, facts): (String, String, String) = conn
            .query_row(
                "SELECT information, subject_key, facts FROM short_term WHERE id = ?1",
                [ids[idx]],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(information, format!("jane-doe\n{fact}"));
        assert_eq!(subject_key, "jane-doe");
        assert_eq!(facts, format!("[\"{fact}\"]"));
    }

    // All-or-nothing: one bad fact refuses the whole call.
    let before = count(&conn, "short_term");
    let refusals_before = count(&conn, "short_term_refusal");
    let bad = "x".repeat(251);
    let err = learn(
        &conn,
        "another-subject",
        &["good fact", &bad],
        &[],
        &pen("stet"),
        None,
    )
    .expect_err("one bad fact refuses all");
    assert_eq!(format!("{err}"), OVER_CAP_REFUSAL);
    assert_eq!(count(&conn, "short_term"), before);
    assert_eq!(count(&conn, "short_term_refusal"), refusals_before + 1);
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
        serde_json::json!({ "subject_key": "thing", "facts": ["a fact"], "pen": "estate" }),
        serde_json::json!({ "subject_key": "thing", "facts": ["a fact"], "extra": true }),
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
                "subject_key": "thing",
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
            "subject_key": "thing",
            "facts": ["a fact"],
        })))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert_eq!(count(&conn, "short_term"), 1);
}
