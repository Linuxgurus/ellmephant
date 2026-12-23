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
use ellmephant::names::{Audience, Key, Pen};
use ellmephant::store::session::Session;
use ellmephant::store::{self, Memory, NO_SUCH_TARGET, resolve_forget};
use rmcp::model::CallToolRequestParams;
use rmcp::{Peer, RoleClient, ServiceExt};
use rusqlite::Connection;
use tower::ServiceExt as _;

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

fn add_memory(conn: &Connection, key: &str, title: &str, body: &str, owner: &str, audience: &str) {
    add_memory_tags(conn, key, title, body, owner, audience, &[]);
}

fn add_memory_tags(
    conn: &Connection,
    key: &str,
    title: &str,
    body: &str,
    owner: &str,
    audience: &str,
    tags: &[&str],
) {
    store::add(
        conn,
        &Memory {
            key: Key::new(key).expect("key"),
            title: title.to_string(),
            body: body.to_string(),
            tags: tags.iter().map(ToString::to_string).collect(),
            asserted_by: Some(pen(owner)),
            owner: Some(pen(owner)),
            audience: Audience::new(audience).expect("audience"),
            ..Default::default()
        },
    )
    .expect("add memory");
}

fn delete_resolved(conn: &Connection, information: &str, who: &str) -> ellmephant::Result<Key> {
    let key = resolve_forget(conn, information, &pen(who))?;
    store::delete(conn, &key, Some(&pen(who)))?;
    Ok(key)
}

#[test]
fn forget_by_key_deletes_synchronously_and_preserves_history() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "gateway-pod",
        "Gateway",
        "the gateway is a pod",
        "stet",
        "public",
    );
    let key = delete_resolved(&conn, "gateway-pod", "stet").expect("forget");
    assert_eq!(key.as_str(), "gateway-pod");
    assert!(store::get(&conn, "gateway-pod").unwrap().is_none());
    let versions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_version WHERE type = 'memory' AND key = 'gateway-pod'",
            [],
            |r| r.get(0),
        )
        .expect("versions");
    assert!(versions >= 1, "delete preserves history");
}

#[test]
fn forget_free_text_resolves_one_visible_match() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "quokka-note",
        "Quokka note",
        "the quokka watches the zanzibar gate",
        "stet",
        "public",
    );
    let key = delete_resolved(&conn, "zanzibar gate", "stet").expect("forget");
    assert_eq!(key.as_str(), "quokka-note");
    assert!(store::get(&conn, "quokka-note").unwrap().is_none());
}

#[test]
fn forget_free_text_with_no_match_refuses_no_such_target() {
    let (_dir, conn) = store();
    add_memory(&conn, "other", "Other", "unrelated body", "stet", "public");
    let err = delete_resolved(&conn, "nothingmatches this phrase", "stet").expect_err("no match");
    assert!(format!("{err}").contains(NO_SUCH_TARGET), "{err}");
    assert!(store::get(&conn, "other").unwrap().is_some());
}

#[test]
fn forget_free_text_with_multiple_matches_refuses_naming_candidates() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "alpha-capybara",
        "Alpha",
        "the capybara lives in the fen",
        "stet",
        "public",
    );
    add_memory(
        &conn,
        "beta-capybara",
        "Beta",
        "another capybara note",
        "stet",
        "public",
    );
    let err = resolve_forget(&conn, "capybara", &pen("stet")).expect_err("ambiguous");
    let text = format!("{err}");
    assert!(text.contains("alpha-capybara"), "{text}");
    assert!(text.contains("beta-capybara"), "{text}");
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM memory", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

#[test]
fn forget_refuses_authority_for_another_pens_owned_and_private_rows() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "stet-public",
        "Stet public",
        "public row",
        "stet",
        "public",
    );
    add_memory(
        &conn,
        "stet-private",
        "Stet private",
        "private row",
        "stet",
        "pen:stet",
    );
    let err = delete_resolved(&conn, "stet-public", "cline").expect_err("owned");
    assert!(format!("{err}").contains("forbidden"), "{err}");
    let err = delete_resolved(&conn, "stet-private", "cline").expect_err("private");
    assert!(format!("{err}").contains("forbidden"), "{err}");
    assert!(store::get(&conn, "stet-public").unwrap().is_some());
    assert!(store::get(&conn, "stet-private").unwrap().is_some());
}

#[test]
fn forget_refuses_protected_without_a_live_lease_and_accepts_with_the_holders_lease() {
    let (_dir, conn) = store();
    add_memory_tags(
        &conn,
        "kept",
        "Kept",
        "protected row",
        "stet",
        "public",
        &["protected"],
    );
    let err = delete_resolved(&conn, "kept", "stet").expect_err("no lease");
    assert!(format!("{err}").contains("PROTECTED"), "{err}");
    let err = delete_resolved(&conn, "kept", "cline").expect_err("other pen");
    assert!(format!("{err}").contains("PROTECTED"), "{err}");
    assert!(store::get(&conn, "kept").unwrap().is_some());

    store::claim::acquire(&conn, "kept", &pen("stet"), None).expect("lease");
    let key = delete_resolved(&conn, "kept", "stet").expect("leased forget");
    assert_eq!(key.as_str(), "kept");
    assert!(store::get(&conn, "kept").unwrap().is_none());
}

fn session(dir: &std::path::Path) -> Session {
    let paths = Paths::from_root(dir);
    paths.ensure().expect("store root");
    let cfg = Config {
        model: "fake-hash-v1".to_string(),
        dim: 64,
        ..Config::default()
    };
    cfg.validate().expect("config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(HashEmbedder::new(64)))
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
async fn forget_round_trips_over_mcp_and_short_term_forget_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = db::open(&Paths::from_root(dir.path())).expect("open");
        seed_pens(&conn);
        add_memory(
            &conn,
            "mcp-target",
            "MCP target",
            "removed over mcp",
            "stet",
            "public",
        );
    }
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
        "forget",
        serde_json::json!({ "information": "mcp-target" }),
    )
    .await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_str(&text(&out)).expect("json");
    assert_eq!(doc["status"], "removed");
    assert_eq!(doc["key"], "mcp-target");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert!(store::get(&conn, "mcp-target").unwrap().is_none());

    let gone = client
        .call_tool(
            CallToolRequestParams::new("short_term_forget")
                .with_arguments(serde_json::json!({ "id": 1 }).as_object().unwrap().clone()),
        )
        .await;
    assert!(gone.is_err(), "short_term_forget is still on the router");
    handle.abort();
}

#[tokio::test]
async fn forget_round_trips_over_http_and_short_term_forget_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = db::open(&Paths::from_root(dir.path())).expect("open");
        seed_pens(&conn);
        add_memory(
            &conn,
            "http-target",
            "HTTP target",
            "removed over http",
            "stet",
            "public",
        );
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by) \
             SELECT id, ?2, NULL FROM pen WHERE name = ?1",
            rusqlite::params!["stet", ellmephant::store::credential::digest("secret")],
        )
        .expect("credential");
    }
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir.path()),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(Some("tok".to_string()));
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(session(dir.path()))), watch);
    let app = http_router(server, "127.0.0.1", state);

    let request = Request::builder()
        .method(Method::POST)
        .uri("/forget?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"information":"http-target"}"#))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "removed");
    assert_eq!(doc["key"], "http-target");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert!(store::get(&conn, "http-target").unwrap().is_none());

    let request = Request::builder()
        .method(Method::POST)
        .uri("/short-term/forget?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"id":1}"#))
        .unwrap();
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
