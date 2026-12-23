use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder};
use ellmephant::error::Result;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::store::session::Session;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{Peer, RoleClient, RunningService};
use tower::ServiceExt as _;

const DIM: usize = 8;
const MODEL: &str = "counting-v1";
const PEN: &str = "tester";
const SECRET: &str = "test-secret";

struct CountingEmbedder {
    inner: HashEmbedder,
    calls: Arc<AtomicUsize>,
}

impl Embedder for CountingEmbedder {
    fn dim(&self) -> usize {
        DIM
    }

    fn model_id(&self) -> &str {
        MODEL
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.embed(texts)
    }
}

fn session(dir: &std::path::Path, calls: Arc<AtomicUsize>) -> Session {
    let paths = Paths::from_root(dir);
    paths.ensure().expect("create store root");
    let conn = db::open(&paths).expect("open store");
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [PEN],
    )
    .expect("seed pen");
    conn.execute(
        "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by)
         SELECT id, ?2, NULL FROM pen WHERE name = ?1",
        rusqlite::params![PEN, ellmephant::store::credential::digest(SECRET)],
    )
    .expect("seed credential");
    let cfg = Config {
        model: MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    };
    cfg.validate().expect("valid config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(CountingEmbedder {
            inner: HashEmbedder::new(DIM),
            calls,
        }))
}

fn pending(dir: &std::path::Path) -> i64 {
    let conn = db::open_read_only(&Paths::from_root(dir)).expect("open read only");
    ellmephant::store::encode::pending(&conn).expect("pending")
}

async fn start_mcp(
    dir: &std::path::Path,
    calls: Arc<AtomicUsize>,
) -> (RunningService<RoleClient, ()>, tokio::task::JoinHandle<()>) {
    let server = MemoryServer::new(session(dir, calls)).with_identity(PEN);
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
    (client, handle)
}

async fn call(
    client: &Peer<RoleClient>,
    name: &'static str,
    args: serde_json::Value,
) -> serde_json::Value {
    let result = client
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().expect("object args").clone()),
        )
        .await
        .expect("tool call");
    let text = result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(!result.is_error.unwrap_or(false), "tool failed: {text}");
    serde_json::from_str(&text).expect("json reply")
}

#[tokio::test]
async fn mcp_create_queues_without_embedding_or_advertising_near() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let (client, handle) = start_mcp(dir.path(), Arc::clone(&calls)).await;

    let reply = call(
        &client,
        "memory_upsert",
        serde_json::json!({ "key": "fresh", "title": "Fresh", "body": "a fresh fact" }),
    )
    .await;
    assert_eq!(reply["status"], serde_json::json!("created"));
    assert_eq!(reply["queued"], serde_json::json!(true));
    assert!(
        reply.get("near").is_none(),
        "near must not be advertised: {reply}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "create must not call the embedder"
    );
    assert_eq!(
        pending(dir.path()),
        1,
        "the document is still queued for encode"
    );

    client.cancel().await.unwrap();
    handle.await.unwrap();
}

#[tokio::test]
async fn http_create_queues_without_embedding_or_advertising_near() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir.path()),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    );
    let server = MemoryServer::with_watch(
        Arc::new(Mutex::new(session(dir.path(), Arc::clone(&calls)))),
        watch,
    );
    let app = http_router(server, "127.0.0.1", state);

    let request = Request::builder()
        .method(Method::POST)
        .uri("/memory?format=json")
        .header("X-Stet-From", PEN)
        .header("X-Stet-Auth", SECRET)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "key": "fresh", "title": "Fresh", "body": "a fresh fact" })
                .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.expect("http request");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply: serde_json::Value = serde_json::from_str(&body).expect("json reply");
    assert_eq!(reply["status"], serde_json::json!("created"));
    assert_eq!(reply["queued"], serde_json::json!(true));
    assert!(
        reply.get("near").is_none(),
        "near must not be advertised: {reply}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "create must not call the embedder"
    );
    assert_eq!(
        pending(dir.path()),
        1,
        "the document is still queued for encode"
    );
}
