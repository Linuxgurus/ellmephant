use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::names::{Audience, Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::consolidator;
use ellmephant::store::short_term::{self, NO_SUCH_TARGET};
use ellmephant::store::{self, Memory, Patch};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use ellmephant::config::Config;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::store::session::Session;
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

fn reader(conn: &Connection, name: &str) -> Reader {
    Reader::pen(&pen(name)).in_tree(conn).with_borrowed(conn)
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

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

#[test]
fn forget_by_key_queues_a_pending_forget_with_target_hash() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "gateway-pod",
        "Gateway",
        "the gateway is a pod",
        "stet",
        "public",
    );
    let hash = store::triage::content_hash(&store::get(&conn, "gateway-pod").unwrap().unwrap());

    let out = short_term::forget(&conn, "gateway-pod", &pen("stet")).expect("forget");
    assert_eq!(out.status, "pending");
    assert_eq!(out.target_key.as_deref(), Some("gateway-pod"));
    assert_eq!(out.target_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(out.reason, None);

    let (information, stored_pen, kind, status, target_key, target_hash): (
        String,
        String,
        String,
        String,
        String,
        String,
    ) = conn
        .query_row(
            "SELECT information, pen, kind, status, target_key, target_hash \
             FROM short_term WHERE id = ?1",
            [out.id],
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
    assert_eq!(information, "gateway-pod");
    assert_eq!(stored_pen, "stet");
    assert_eq!(kind, "forget");
    assert_eq!(status, "pending");
    assert_eq!(target_key, "gateway-pod");
    assert_eq!(target_hash, hash);
    assert_eq!(count(&conn, "memory"), 1, "enqueue does not delete");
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
    let out = short_term::forget(&conn, "zanzibar gate", &pen("stet")).expect("forget");
    assert_eq!(out.status, "pending");
    assert_eq!(out.target_key.as_deref(), Some("quokka-note"));
}

#[test]
fn forget_free_text_with_no_match_is_discarded_no_such_target() {
    let (_dir, conn) = store();
    add_memory(&conn, "other", "Other", "unrelated body", "stet", "public");
    let out =
        short_term::forget(&conn, "nothingmatches this phrase", &pen("stet")).expect("forget");
    assert_eq!(out.status, "discarded");
    assert_eq!(out.reason.as_deref(), Some(NO_SUCH_TARGET));
    assert_eq!(out.target_key, None);
    assert_eq!(count(&conn, "short_term"), 0);
    let (kind, reason): (String, String) = conn
        .query_row(
            "SELECT kind, reason FROM short_term_discard WHERE id = ?1",
            [out.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("discard row");
    assert_eq!(kind, "forget");
    assert_eq!(reason, "no such target");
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
    let err = short_term::forget(&conn, "capybara", &pen("stet")).expect_err("ambiguous");
    let text = format!("{err}");
    assert!(text.contains("alpha-capybara"), "{text}");
    assert!(text.contains("beta-capybara"), "{text}");
    assert_eq!(count(&conn, "short_term"), 0);
    assert_eq!(count(&conn, "short_term_discard"), 0);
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

    let err = short_term::forget(&conn, "stet-public", &pen("cline")).expect_err("owned");
    assert!(format!("{err}").contains("forbidden"), "{err}");
    let err = short_term::forget(&conn, "stet-private", &pen("cline")).expect_err("private");
    assert!(format!("{err}").contains("forbidden"), "{err}");
    assert_eq!(count(&conn, "short_term"), 0);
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
    let err = short_term::forget(&conn, "kept", &pen("stet")).expect_err("no lease");
    assert!(format!("{err}").contains("PROTECTED"), "{err}");
    let err = short_term::forget(&conn, "kept", &pen("cline")).expect_err("other pen");
    assert!(format!("{err}").contains("PROTECTED"), "{err}");
    assert_eq!(count(&conn, "short_term"), 0);

    store::claim::acquire(&conn, "kept", &pen("stet"), None).expect("lease");
    let out = short_term::forget(&conn, "kept", &pen("stet")).expect("leased forget");
    assert_eq!(out.status, "pending");
}

#[test]
fn execute_forget_removes_the_target_and_records_the_receipt() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "obsolete",
        "Obsolete",
        "older note that should go",
        "stet",
        "public",
    );
    let queued = short_term::forget(&conn, "obsolete", &pen("stet")).expect("forget");
    let out = consolidator::execute_forget(&conn, &pen("stet"), queued.id, Some("stale fact"))
        .expect("execute");
    assert_eq!(out.item_id, queued.id);
    assert_eq!(out.status, "removed");
    assert_eq!(out.removed_key.as_deref(), Some("obsolete"));
    assert_eq!(out.reason, None);
    assert!(store::get(&conn, "obsolete").unwrap().is_none());

    let (status, filed_key, receipt, resolved_at): (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = conn
        .query_row(
            "SELECT status, filed_key, receipt, resolved_at FROM short_term WHERE id = ?1",
            [queued.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("item row");
    assert_eq!(status, "filed");
    assert_eq!(filed_key.as_deref(), Some("obsolete"));
    assert_eq!(receipt.as_deref(), Some("stale fact"));
    assert!(resolved_at.is_some());
    let versions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_version WHERE type = 'memory' AND key = 'obsolete'",
            [],
            |r| r.get(0),
        )
        .expect("versions");
    assert!(versions >= 1, "delete preserves history");
}

#[test]
fn execute_forget_discards_when_target_is_missing() {
    let (_dir, conn) = store();
    add_memory(&conn, "gone", "Gone", "soon removed", "stet", "public");
    let queued = short_term::forget(&conn, "gone", &pen("stet")).expect("forget");
    store::delete(&conn, &Key::new("gone").unwrap(), Some(&pen("stet"))).expect("delete");
    let out = consolidator::execute_forget(&conn, &pen("stet"), queued.id, None).expect("execute");
    assert_eq!(out.status, "discarded");
    assert_eq!(out.reason.as_deref(), Some(NO_SUCH_TARGET));
    assert_eq!(count(&conn, "short_term"), 0);
    let reason: String = conn
        .query_row(
            "SELECT reason FROM short_term_discard WHERE id = ?1",
            [out.discard_id.unwrap()],
            |r| r.get(0),
        )
        .expect("discard");
    assert_eq!(reason, "no such target");
}

#[test]
fn execute_forget_refuses_when_the_target_hash_changed_and_keeps_new_text() {
    let (_dir, conn) = store();
    add_memory(&conn, "moving", "Moving", "original text", "stet", "public");
    let queued = short_term::forget(&conn, "moving", &pen("stet")).expect("forget");
    store::merge(
        &conn,
        &Patch {
            key: Some(Key::new("moving").unwrap()),
            body: Some("edited text".to_string()),
            acted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .expect("edit");

    let out = consolidator::execute_forget(&conn, &pen("stet"), queued.id, None).expect("execute");
    assert_eq!(out.status, "refused");
    let reason = out.reason.expect("reason");
    assert!(reason.contains("changed"), "{reason}");
    assert!(reason.contains("hash"), "{reason}");
    let kept = store::get(&conn, "moving").unwrap().expect("new text kept");
    assert_eq!(kept.body, "edited text");
    assert_eq!(count(&conn, "short_term"), 0);
    let discard_reason: String = conn
        .query_row(
            "SELECT reason FROM short_term_discard WHERE id = ?1",
            [out.discard_id.unwrap()],
            |r| r.get(0),
        )
        .expect("discard");
    assert_eq!(discard_reason, reason);
}

#[test]
fn execute_forget_refuses_when_the_protected_lease_lapsed() {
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
    store::claim::acquire(&conn, "kept", &pen("stet"), None).expect("lease");
    let queued = short_term::forget(&conn, "kept", &pen("stet")).expect("forget");
    store::claim::release(&conn, "kept", &pen("stet")).expect("release");
    let out = consolidator::execute_forget(&conn, &pen("stet"), queued.id, None).expect("execute");
    assert_eq!(out.status, "refused");
    let reason = out.reason.expect("reason");
    assert!(reason.contains("PROTECTED"), "{reason}");
    assert!(store::get(&conn, "kept").unwrap().is_some());
    assert_eq!(count(&conn, "short_term_discard"), 1);
}

#[test]
fn forget_rows_are_excluded_from_claim_and_group_pull() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "target",
        "Target",
        "zanzibar target note",
        "stet",
        "public",
    );
    let forget = short_term::forget(&conn, "target", &pen("stet")).expect("forget");
    conn.execute(
        "UPDATE short_term SET created = datetime('now', '-20 minutes') WHERE id = ?1",
        [forget.id],
    )
    .expect("age");
    assert!(
        consolidator::claim(&conn, &pen("stet"))
            .expect("claim")
            .is_none()
    );
    let out = consolidator::group_pull(&conn, None, &reader(&conn, "stet"), &pen("stet"), 8, None)
        .expect("group pull");
    assert!(out.group_id.is_none());
    assert!(out.items.is_empty());
    let (status, group_id): (String, Option<String>) = conn
        .query_row(
            "SELECT status, group_id FROM short_term WHERE id = ?1",
            [forget.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("forget row");
    assert_eq!(status, "pending");
    assert!(group_id.is_none());

    conn.execute(
        "INSERT INTO short_term (information, pen, kind, status) \
         VALUES ('zanzibar remember seed', 'stet', 'remember', 'pending')",
        [],
    )
    .expect("remember");
    let remember_id = conn.last_insert_rowid();
    conn.execute(
        "UPDATE short_term SET created = datetime('now', '-20 minutes') WHERE id = ?1",
        [remember_id],
    )
    .expect("age remember");
    let out = consolidator::group_pull(&conn, None, &reader(&conn, "stet"), &pen("stet"), 8, None)
        .expect("group pull");
    let ids: Vec<i64> = out.items.iter().map(|item| item.id).collect();
    assert_eq!(ids, vec![remember_id]);
    assert!(!ids.contains(&forget.id));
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
async fn forget_and_short_term_forget_round_trip_over_mcp() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = db::open(&Paths::from_root(dir.path())).expect("open");
        seed_pens(&conn);
        add_memory(
            &conn,
            "mcp-target",
            "MCP target",
            "queued over mcp",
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
    assert_eq!(doc["status"], "pending");
    assert_eq!(doc["target_key"], "mcp-target");
    let id = doc["id"].as_i64().expect("id");

    let out = call(
        &client,
        "short_term_forget",
        serde_json::json!({ "id": id, "receipt": "mcp removed" }),
    )
    .await;
    assert!(!out.is_error.unwrap_or(false), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_str(&text(&out)).expect("json");
    assert_eq!(doc["status"], "removed");
    assert_eq!(doc["removed_key"], "mcp-target");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert!(store::get(&conn, "mcp-target").unwrap().is_none());
    handle.abort();
}

#[tokio::test]
async fn forget_and_short_term_forget_round_trip_over_http() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = db::open(&Paths::from_root(dir.path())).expect("open");
        seed_pens(&conn);
        add_memory(
            &conn,
            "http-target",
            "HTTP target",
            "queued over http",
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
    assert_eq!(doc["status"], "pending");
    let id = doc["id"].as_i64().expect("id");

    let request = Request::builder()
        .method(Method::POST)
        .uri("/short-term/forget?format=json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .header("X-Stet-From", "stet")
        .header("X-Stet-Auth", "secret")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "id": id, "receipt": "http removed" }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(doc["status"], "removed");
    let conn = db::open(&Paths::from_root(dir.path())).expect("open");
    assert!(store::get(&conn, "http-target").unwrap().is_none());
}
