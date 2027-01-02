mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use common::temp_store;
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::store::hygiene::{self, Row};
use ellmephant::store::session::Session;
use ellmephant::store::{self, Memory};
use rmcp::model::CallToolRequestParams;
use rmcp::{Peer, RoleClient, ServiceExt};
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";

fn memory(key: &str, body: &str, tags: &[&str]) -> Memory {
    Memory {
        key: ellmephant::names::Key::new(key).unwrap(),
        title: format!("Title {key}"),
        body: body.to_string(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn add(conn: &rusqlite::Connection, embedder: &HashEmbedder, key: &str, body: &str, tags: &[&str]) {
    common::add_now(conn, embedder, &memory(key, body, tags)).expect("add memory");
}

fn add_run(
    conn: &rusqlite::Connection,
    embedder: &HashEmbedder,
    key: &str,
    kind: &str,
    body: &str,
) {
    let tag = format!("hygiene-run:{kind}");
    common::seed_dated_now(conn, embedder, &memory(key, body, &["hygiene", &tag]))
        .expect("seed run record");
}

fn row<'a>(report: &'a hygiene::Report, kind: &str) -> &'a Row {
    report
        .rows
        .iter()
        .find(|r| r.kind == kind)
        .unwrap_or_else(|| {
            panic!(
                "no row {kind} in {:?}",
                report.rows.iter().map(|r| &r.kind).collect::<Vec<_>>()
            )
        })
}

fn cfg() -> Config {
    Config {
        model: HASH_MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    }
}

fn session(paths: Paths) -> Session {
    let cfg = cfg();
    cfg.validate().expect("valid config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn get_http_app(paths: Paths) -> axum::Router {
    let watch = Arc::new(LockWatch::new());
    let cfg = cfg();
    let state = HttpState::new(paths.clone(), cfg, Arc::clone(&watch), Instant::now());
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(session(paths))), watch);
    http_router(server, "127.0.0.1", state)
}

async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, String, Option<String>) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .expect("http request");
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        String::from_utf8_lossy(&bytes).into_owned(),
        content_type,
    )
}

async fn call_mcp(
    client: &Peer<RoleClient>,
    name: &'static str,
    args: serde_json::Value,
) -> String {
    let result = client
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().expect("object args").clone()),
        )
        .await
        .expect("tool call");
    assert!(!result.is_error.unwrap_or(false), "tool error: {result:?}");
    result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

#[test]
fn registry_derives_each_type_state_cost_run_and_trigger() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    add(
        &conn,
        &embedder,
        "hygiene-coherence",
        "rules for coherence",
        &["hygiene", "hygiene-type", "hygiene-cost-high"],
    );
    add(
        &conn,
        &embedder,
        "hygiene-missing-tags",
        "rules for missing tags",
        &["hygiene", "hygiene-type", "hygiene-cost-moderate"],
    );
    add(
        &conn,
        &embedder,
        "hygiene-newtype",
        "WIP: DO NOT FOLLOW YET\nnot tuned yet",
        &["hygiene", "hygiene-type", "hygiene-cost-low"],
    );
    add(
        &conn,
        &embedder,
        "hygiene-memory-conflicts",
        "PLACEHOLDER by necessity; no detector yet.",
        &["hygiene", "hygiene-type"],
    );
    add(
        &conn,
        &embedder,
        "hygiene-stale",
        "DECLINED: full sweep every week.\nREOPEN when a change removes a whole subsystem.",
        &["hygiene", "hygiene-type", "hygiene-cost-high"],
    );
    add(
        &conn,
        &embedder,
        "hygiene-labels",
        "DECLINED: rename by hand.\nREOPEN when one-transaction rename exists.",
        &["hygiene", "hygiene-type", "hygiene-cost-moderate"],
    );

    add_run(
        &conn,
        &embedder,
        "hygiene-2026-10-24-coherence",
        "coherence",
        "nothing found",
    );
    add_run(
        &conn,
        &embedder,
        "hygiene-2026-10-26-coherence",
        "coherence",
        "one pair merged",
    );
    add_run(
        &conn,
        &embedder,
        "hygiene-2026-11-01-labels",
        "labels",
        "decline condition exercised",
    );
    add(
        &conn,
        &embedder,
        "trigger-one",
        "a suspicion",
        &["needs-hygiene-coherence"],
    );
    add(
        &conn,
        &embedder,
        "trigger-two",
        "another suspicion",
        &["needs-coherence"],
    );

    let report = hygiene::compute(&conn).expect("registry");

    let coherence = row(&report, "coherence");
    assert_eq!(coherence.cost.as_deref(), Some("high"));
    assert_eq!(coherence.state, "live");
    assert_eq!(coherence.last_run.as_deref(), Some("2026-10-26"));
    assert_eq!(coherence.open_triggers, 2);
    assert_eq!(
        coherence.trigger_keys,
        vec!["trigger-one".to_string(), "trigger-two".to_string()]
    );
    assert!(coherence.next_action.contains("trigger"));
    assert!(!coherence.suspect);

    let missing = row(&report, "missing-tags");
    assert_eq!(missing.cost.as_deref(), Some("moderate"));
    assert_eq!(missing.state, "live");
    assert_eq!(missing.last_run, None);
    assert_eq!(missing.open_triggers, 0);
    assert!(missing.next_action.contains("no run recorded"));

    let wip = row(&report, "newtype");
    assert_eq!(wip.state, "wip");
    assert_eq!(wip.cost.as_deref(), Some("low"));
    assert!(wip.next_action.to_lowercase().contains("wip"));

    let placeholder = row(&report, "memory-conflicts");
    assert_eq!(placeholder.state, "placeholder");
    assert_eq!(placeholder.cost, None);
    assert!(placeholder.next_action.contains("nothing can find"));

    let declined = row(&report, "stale");
    assert_eq!(declined.state, "declined");
    assert!(!declined.suspect);
    assert!(declined.next_action.contains("REOPEN"));

    let suspect = row(&report, "labels");
    assert_eq!(suspect.state, "declined");
    assert!(suspect.suspect, "a declined type with a run is suspect");
    assert!(suspect.next_action.contains("SUSPECT"));
}

#[test]
fn a_type_with_no_record_and_a_deleted_run_empties_last_run() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    add(
        &conn,
        &embedder,
        "hygiene-tags",
        "tag rules",
        &["hygiene", "hygiene-type", "hygiene-cost-low"],
    );

    let before = hygiene::compute(&conn).expect("registry");
    assert_eq!(row(&before, "tags").last_run, None);

    add_run(
        &conn,
        &embedder,
        "hygiene-2026-10-24-tags",
        "tags",
        "nothing found",
    );
    let found = store::tags::keys_with(&conn, "hygiene-run:tags").expect("tag query");
    assert_eq!(
        found.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
        vec!["hygiene-2026-10-24-tags"],
        "an empty pass is recorded and findable by its run tag"
    );

    let with_run = hygiene::compute(&conn).expect("registry");
    assert_eq!(
        row(&with_run, "tags").last_run.as_deref(),
        Some("2026-10-24")
    );

    conn.execute(
        "DELETE FROM memory WHERE key = 'hygiene-2026-10-24-tags'",
        [],
    )
    .expect("delete run record");

    let after = hygiene::compute(&conn).expect("registry");
    assert_eq!(
        row(&after, "tags").last_run,
        None,
        "derived state: deleting the run row empties last run"
    );
}

#[test]
fn a_new_type_appears_without_any_registry_edit() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    add(
        &conn,
        &embedder,
        "hygiene-links",
        "link rules",
        &["hygiene", "hygiene-type", "hygiene-cost-low"],
    );
    assert!(
        hygiene::compute(&conn)
            .unwrap()
            .rows
            .iter()
            .any(|r| r.kind == "links")
    );

    add(
        &conn,
        &embedder,
        "hygiene-brand-new",
        "new rules",
        &["hygiene", "hygiene-type", "hygiene-cost-high"],
    );
    let report = hygiene::compute(&conn).unwrap();
    let new = row(&report, "brand-new");
    assert_eq!(new.cost.as_deref(), Some("high"));
    assert_eq!(new.state, "live");
}

#[test]
fn a_declined_type_with_a_met_reopen_marker_is_suspect() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        "hygiene-projects",
        "DECLINED: repair old projects.\nREOPEN condition met: the writer now clears dates.",
        &["hygiene", "hygiene-type", "hygiene-cost-moderate"],
    );
    let report = hygiene::compute(&conn).unwrap();
    let projects = row(&report, "projects");
    assert_eq!(projects.state, "declined");
    assert!(projects.suspect);
    assert!(projects.next_action.contains("SUSPECT"));
}

#[tokio::test]
async fn hygiene_index_is_served_over_mcp_and_http() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    add(
        &conn,
        &embedder,
        "hygiene-coherence",
        "rules",
        &["hygiene", "hygiene-type", "hygiene-cost-high"],
    );
    add_run(
        &conn,
        &embedder,
        "hygiene-2026-10-24-coherence",
        "coherence",
        "nothing found",
    );
    add(
        &conn,
        &embedder,
        "trigger-one",
        "a suspicion",
        &["needs-hygiene-coherence"],
    );
    drop(conn);

    let app = get_http_app(paths.clone());
    let (status, body, content_type) = get_json(&app, "/hygiene?format=json").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(content_type.unwrap().starts_with("application/json"));
    let http_doc: serde_json::Value = serde_json::from_str(&body).expect("json");
    let cols: Vec<&str> = http_doc["cols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for col in [
        "type",
        "cost",
        "state",
        "last_run",
        "open_triggers",
        "next_action",
    ] {
        assert!(cols.contains(&col), "missing column {col}: {cols:?}");
    }
    let rows = http_doc["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{http_doc}");
    let type_index = cols.iter().position(|c| *c == "type").unwrap();
    let last_index = cols.iter().position(|c| *c == "last_run").unwrap();
    let trigger_index = cols.iter().position(|c| *c == "open_triggers").unwrap();
    assert_eq!(rows[0][type_index], serde_json::json!("coherence"));
    assert_eq!(rows[0][last_index], serde_json::json!("2026-10-24"));
    assert_eq!(rows[0][trigger_index], serde_json::json!(1));

    let (status, text, content_type) = get_json(&app, "/hygiene").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(content_type.unwrap().starts_with("text/plain"));
    assert!(text.contains("coherence"), "{text}");
    assert!(text.contains("high"), "{text}");
    assert!(text.contains("2026-10-24"), "{text}");

    let server = MemoryServer::new(session(paths)).with_identity("tester");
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
    let mcp_text = call_mcp(&client, "hygiene_index", serde_json::json!({})).await;
    let mcp_doc: serde_json::Value = serde_json::from_str(&mcp_text).expect("mcp json");
    assert_eq!(
        mcp_doc["rows"], http_doc["rows"],
        "both doors render the same derived rows"
    );
    assert_eq!(mcp_doc["cols"], http_doc["cols"]);
    client.cancel().await.expect("cancel");
    handle.await.expect("join");
}
