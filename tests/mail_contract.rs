use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use ellmephant::config::{Config, Paths};
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::store::session::Session;
use rmcp::model::CallToolRequestParams;
use rmcp::{RoleClient, ServiceExt};
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";
const TOKEN: &str = "door";
const PEN: &str = "tester";
const OTHER: &str = "other";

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
    let conn = ellmephant::db::open(&paths).expect("open");
    let mut secrets = Vec::new();
    for name in [PEN, OTHER] {
        conn.execute(
            "INSERT INTO pen (name, kind, parent_id)
             VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [name],
        )
        .expect("seed pen");
        secrets.push(ellmephant::store::credential::issue(&conn, name, None).expect("issue"));
    }
    (secrets[0].clone(), secrets[1].clone())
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

async fn request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    identity: Option<(&str, &str)>,
    content_type: Option<&str>,
    body: &str,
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
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .expect("http request");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn peer(
    server: MemoryServer,
    declared: Option<&str>,
) -> rmcp::service::RunningService<RoleClient, ()> {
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
    ().serve(client_io).await.expect("client handshake")
}

async fn mcp_call(
    server: MemoryServer,
    declared: Option<&str>,
    tool: &str,
    args: serde_json::Value,
) -> Result<String, String> {
    let service = peer(server, declared).await;
    let result = service
        .peer()
        .call_tool(
            CallToolRequestParams::new(tool.to_string())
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

async fn seed_letter(app: &axum::Router, secret: &str) -> i64 {
    let body = serde_json::json!({
        "sender": OTHER, "recipient": OTHER, "subject": "s", "body": "private words",
    })
    .to_string();
    let (status, out) = request(
        app,
        Method::POST,
        "/mail?format=json",
        Some((OTHER, secret)),
        Some("application/json"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed letter: {out}");
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("letter json");
    parsed["seq"].as_i64().expect("seq")
}

#[tokio::test]
async fn another_pens_letter_is_not_found_by_seq_on_either_door() {
    let dir = tempfile::tempdir().unwrap();
    let (secret, other_secret) = provision(dir.path());
    let (app, mcp) = doors(dir.path());
    let seq = seed_letter(&app, &other_secret).await;

    let (status, body) = request(
        &app,
        Method::GET,
        &format!("/mail/{seq}?format=json"),
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a seq from another pen's spool is not in this box: {body}"
    );

    let mcp_body = mcp_call(
        mcp.clone(),
        Some(PEN),
        "mail_get",
        serde_json::json!({ "seq": seq }),
    )
    .await
    .expect("mail_get over MCP answers rather than refusing");
    let parsed: serde_json::Value = serde_json::from_str(&mcp_body).expect("json");
    assert!(
        parsed["letter"].is_null(),
        "the other pen's letter is not found: {mcp_body}"
    );

    // And the miss did not mark someone else's letter read.
    let unseen = mcp_call(
        mcp,
        Some(OTHER),
        "mail_index",
        serde_json::json!({ "count": 10 }),
    )
    .await
    .expect("the owner may index");
    let unseen: serde_json::Value = serde_json::from_str(&unseen).expect("json");
    assert_eq!(
        unseen["unread"], 1,
        "the letter is still unread for its owner"
    );
    assert_eq!(unseen["letters"][0]["read"], false);
}

#[tokio::test]
async fn a_pen_may_open_its_own_box_on_both_doors() {
    let dir = tempfile::tempdir().unwrap();
    let (secret, _other_secret) = provision(dir.path());
    let (app, mcp) = doors(dir.path());

    let (status, body) = request(
        &app,
        Method::GET,
        "/mail?count=10",
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "own box over HTTP: {body}");
    assert!(
        body.contains("| seq | at | read | from | title |"),
        "{body}"
    );
    mcp_call(
        mcp,
        Some(PEN),
        "mail_index",
        serde_json::json!({ "count": 10 }),
    )
    .await
    .expect("own box over MCP");
}

#[tokio::test]
async fn the_four_read_verbs_answer_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let (secret, other_secret) = provision(dir.path());
    let (app, _mcp) = doors(dir.path());

    let body = serde_json::json!({
        "sender": OTHER, "recipient": PEN, "subject": "velero restore",
        "body": "the volume came back",
    })
    .to_string();
    let (status, out) = request(
        &app,
        Method::POST,
        "/mail?format=json",
        Some((OTHER, &other_secret)),
        Some("application/json"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed letter: {out}");
    let seq = serde_json::from_str::<serde_json::Value>(&out).expect("json")["seq"]
        .as_i64()
        .expect("seq");

    let (status, index) = request(
        &app,
        Method::GET,
        "/mail?count=10",
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "index: {index}");
    assert!(
        index.contains("| seq | at | read | from | title |"),
        "{index}"
    );

    let (status, found) = request(
        &app,
        Method::GET,
        "/mail/search?needle=velero",
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search: {found}");
    assert!(
        found.contains("| seq | at | read | from | title |"),
        "{found}"
    );

    let (status, got) = request(
        &app,
        Method::GET,
        &format!("/mail/{seq}"),
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get: {got}");
    assert!(got.contains("the volume came back"), "{got}");

    let (status, next) = request(
        &app,
        Method::GET,
        "/mail/next",
        Some((PEN, &secret)),
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "next: {next}");
    assert!(
        next.contains("no unread mail"),
        "the one letter was already fetched: {next}"
    );
}

#[tokio::test]
async fn a_garbage_deadline_is_refused_on_both_doors() {
    let dir = tempfile::tempdir().unwrap();
    let (secret, _other_secret) = provision(dir.path());
    let (app, mcp) = doors(dir.path());

    let bad = serde_json::json!({
        "grantor": PEN, "surrogate": OTHER, "expires_at": "later",
    })
    .to_string();
    let (status, out) = request(
        &app,
        Method::POST,
        "/mail/surrogate/grant?format=json",
        Some((PEN, &secret)),
        Some("application/json"),
        &bad,
    )
    .await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
        "HTTP accepted a garbage deadline: {status} {out}"
    );
    assert!(out.contains("RFC3339"), "{out}");

    let err = mcp_call(
        mcp.clone(),
        Some(PEN),
        "mail_surrogate_grant",
        serde_json::json!({
            "grantor": PEN, "surrogate": OTHER, "expires_at": "later",
        }),
    )
    .await
    .expect_err("MCP accepted a garbage deadline");
    assert!(err.contains("RFC3339"), "{err}");

    // An RFC3339 past deadline is accepted and lapses immediately on both doors.
    let past = serde_json::json!({
        "grantor": PEN, "surrogate": OTHER, "expires_at": "2000-01-01T00:00:00Z",
    })
    .to_string();
    let (status, out) = request(
        &app,
        Method::POST,
        "/mail/surrogate/grant?format=json",
        Some((PEN, &secret)),
        Some("application/json"),
        &past,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "HTTP grant: {out}");
    assert!(out.contains("2000-01-01 00:00:00"), "{out}");

    let ok = mcp_call(
        mcp,
        Some(PEN),
        "mail_surrogate_grant",
        serde_json::json!({
            "grantor": PEN, "surrogate": OTHER, "expires_at": "2000-01-01T00:00:00Z",
        }),
    )
    .await
    .expect("MCP grant");
    assert!(ok.contains("2000-01-01 00:00:00"), "{ok}");
}

#[tokio::test]
async fn an_unproven_reader_is_refused_on_both_doors() {
    let dir = tempfile::tempdir().unwrap();
    let (_secret, other_secret) = provision(dir.path());
    let (app, mcp) = doors(dir.path());
    seed_letter(&app, &other_secret).await;

    let (status, body) = request(&app, Method::GET, "/mail", None, None, "").await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        "HTTP refused an unproven mail reader with {status}: {body}"
    );

    let mcp_body = mcp_call(mcp, None, "mail_index", serde_json::json!({}))
        .await
        .expect_err("MCP accepted an unproven mail reader");
    assert!(
        mcp_body.contains("proven identity"),
        "MCP refused, but not at the identity gate: {mcp_body}"
    );
}
