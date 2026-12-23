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
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";
const TOKEN: &str = "door";
const READER: &str = "tester";
const SENDER: &str = "james";

fn pen(name: &str) -> Pen {
    Pen::new(name).unwrap()
}

fn session(dir: &std::path::Path) -> Session {
    let paths = Paths::from_root(dir);
    paths.ensure().expect("create store root");
    let cfg = Config {
        model: HASH_MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    };
    cfg.validate().expect("valid config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn provision(dir: &std::path::Path) -> (String, String) {
    let paths = Paths::from_root(dir);
    let conn = db::open(&paths).expect("open");
    let mut secrets = Vec::new();
    for name in [READER, SENDER] {
        conn.execute(
            "INSERT INTO pen (name, kind, parent_id)
             VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [name],
        )
        .expect("seed pen");
        secrets.push(
            ellmephant::store::credential::issue(&conn, &pen(name), None)
                .expect("issue credential"),
        );
    }
    let reader = secrets.remove(0);
    let sender = secrets.remove(0);
    (reader, sender)
}

fn doors(dir: &std::path::Path) -> (axum::Router, MemoryServer) {
    let watch = Arc::new(LockWatch::new());
    let shared = Arc::new(Mutex::new(session(dir)));
    let mcp = MemoryServer::with_watch(Arc::clone(&shared), Arc::clone(&watch));
    let state = HttpState::new(
        Paths::from_root(dir),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(Some(TOKEN.to_string()));
    let app = http_router(
        MemoryServer::with_watch(Arc::clone(&shared), Arc::clone(&watch)),
        "127.0.0.1",
        state,
    );
    (app, mcp)
}

async fn http(
    app: &axum::Router,
    method: Method,
    uri: &str,
    identity: Option<(&str, &str)>,
    body: serde_json::Value,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    if let Some((from, auth)) = identity {
        builder = builder
            .header("X-Stet-From", from)
            .header("X-Stet-Auth", auth);
    }
    if !body.is_null() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let payload = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(payload)).unwrap())
        .await
        .expect("http request");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn mcp_call(
    server: MemoryServer,
    declared: Option<&str>,
    name: &'static str,
    args: serde_json::Value,
) -> Result<String, String> {
    let server = match declared {
        Some(pen) => server.with_identity(pen),
        None => server,
    };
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
    let client = ().serve(client_io).await.expect("client handshake");
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().expect("object args").clone()),
        )
        .await
        .expect("tool call");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    if result.is_error.unwrap_or(false) {
        Err(text)
    } else {
        Ok(text)
    }
}

#[tokio::test]
async fn channel_send_and_read_work_across_both_doors_with_one_read_position() {
    let dir = tempfile::tempdir().unwrap();
    let (reader_secret, sender_secret) = provision(dir.path());
    let (app, mcp) = doors(dir.path());
    let reader = Some((READER, reader_secret.as_str()));
    let sender = Some((SENDER, sender_secret.as_str()));

    let (status, body) = http(
        &app,
        Method::POST,
        "/channels/general/messages?format=json",
        sender,
        serde_json::json!({ "body": "hello from http" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent: serde_json::Value = serde_json::from_str(&body).expect("sent JSON");
    let first_seq = sent["seq"].as_i64().expect("seq");

    let (status, body) = http(
        &app,
        Method::GET,
        "/channels?format=json",
        reader,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listing: serde_json::Value = serde_json::from_str(&body).expect("listing JSON");
    assert!(
        listing["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["key"] == "general" && c["title"] == "General"),
        "{body}"
    );
    assert_eq!(listing["listener"], "tester");
    assert_eq!(listing["unread"][0]["channel"], "general");
    assert_eq!(listing["unread"][0]["count"], 1);
    assert!(listing.get("breach").is_none(), "the gate surface is gone");

    let listed = mcp_call(
        mcp.clone(),
        Some(READER),
        "channel_list",
        serde_json::json!({}),
    )
    .await
    .expect("mcp channel_list");
    let listed: serde_json::Value = serde_json::from_str(&listed).expect("mcp listing JSON");
    assert_eq!(listed["unread"][0]["count"], 1);

    let history = mcp_call(
        mcp.clone(),
        Some(READER),
        "channel_history",
        serde_json::json!({ "channel": "general" }),
    )
    .await
    .expect("mcp channel_history");
    let history: serde_json::Value = serde_json::from_str(&history).expect("history JSON");
    assert_eq!(history["messages"][0]["seq"], first_seq);
    assert_eq!(history["messages"][0]["body"], "hello from http");

    let (status, body) = http(
        &app,
        Method::GET,
        "/channels?format=json",
        reader,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listing: serde_json::Value = serde_json::from_str(&body).expect("listing JSON");
    assert_eq!(
        listing["unread"],
        serde_json::json!([]),
        "history read the room"
    );

    let (status, body) = http(
        &app,
        Method::GET,
        "/channels/general/messages?since=0&format=json",
        reader,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reread: serde_json::Value = serde_json::from_str(&body).expect("history JSON");
    assert_eq!(reread["messages"].as_array().unwrap().len(), 1);

    let sent = mcp_call(
        mcp.clone(),
        Some(SENDER),
        "channel_send",
        serde_json::json!({ "channel": "general", "body": "hello from mcp" }),
    )
    .await
    .expect("mcp channel_send");
    let sent: serde_json::Value = serde_json::from_str(&sent).expect("sent JSON");
    assert_eq!(sent["body"], "hello from mcp");

    let (status, body) = http(
        &app,
        Method::GET,
        "/channels?format=json",
        reader,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listing: serde_json::Value = serde_json::from_str(&body).expect("listing JSON");
    assert_eq!(
        listing["unread"][0]["count"], 1,
        "the mcp message is unread"
    );
    let read = match http(
        &app,
        Method::GET,
        "/channels/general/messages?format=json",
        reader,
        serde_json::json!(null),
    )
    .await
    {
        (StatusCode::OK, body) => {
            let doc: serde_json::Value = serde_json::from_str(&body).expect("history JSON");
            assert_eq!(doc["messages"].as_array().unwrap().len(), 2);
            body
        }
        (status, body) => panic!("history failed {status}: {body}"),
    };
    assert!(read.contains("hello from mcp"));

    let (status, body) = http(
        &app,
        Method::POST,
        "/channels?format=json",
        reader,
        serde_json::json!({ "channel": "builds", "title": "Build notices" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("created JSON");
    assert_eq!(created["key"], "builds");
    assert_eq!(created["title"], "Build notices");
}

#[tokio::test]
async fn channel_writes_need_a_proven_pen_on_both_doors() {
    let dir = tempfile::tempdir().unwrap();
    let _ = provision(dir.path());
    let (app, mcp) = doors(dir.path());

    let (status, body) = http(
        &app,
        Method::POST,
        "/channels/general/messages?format=json",
        None,
        serde_json::json!({ "body": "unproven" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(body.contains("proven pen"), "{body}");

    let (status, body) = http(
        &app,
        Method::GET,
        "/channels/general/messages?format=json",
        None,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let err = mcp_call(
        mcp.clone(),
        None,
        "channel_send",
        serde_json::json!({ "channel": "general", "body": "unproven" }),
    )
    .await
    .expect_err("MCP send without identity");
    assert!(err.contains("proven identity"), "{err}");

    let err = mcp_call(
        mcp,
        None,
        "channel_history",
        serde_json::json!({ "channel": "general" }),
    )
    .await
    .expect_err("MCP history without identity");
    assert!(err.contains("proven identity"), "{err}");
}
