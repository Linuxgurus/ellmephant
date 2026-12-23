use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, BodyDataStream, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::http::{HttpState, LockWatch};
use ellmephant::mcp::{MemoryServer, http_router};
use ellmephant::model::Spec;
use ellmephant::names::{ChannelKey, Pen};
use ellmephant::store::channel;
use ellmephant::store::session::Session;
use tokio_stream::StreamExt;
use tower::ServiceExt as _;

const DIM: usize = 64;
const HASH_MODEL: &str = "fake-hash-v1";
const PEN: &str = "tester";
const SENDER: &str = "james";
const CHANNEL: &str = "general";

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

fn app(dir: &std::path::Path, token: Option<&str>) -> axum::Router {
    let watch = Arc::new(LockWatch::new());
    let state = HttpState::new(
        Paths::from_root(dir),
        Config::default(),
        Arc::clone(&watch),
        Instant::now(),
    )
    .with_write_token(token.map(ToString::to_string));
    let server = MemoryServer::with_watch(Arc::new(Mutex::new(session(dir))), watch);
    http_router(server, "127.0.0.1", state)
}

fn setup() -> (tempfile::TempDir, axum::Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(dir.path());
    paths.ensure().expect("create store root");
    let conn = db::open(&paths).expect("open");
    for name in [PEN, SENDER] {
        conn.execute(
            "INSERT INTO pen (name, kind, parent_id)
             VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [name],
        )
        .expect("seed pen");
    }
    let secret =
        ellmephant::store::credential::issue(&conn, &pen(PEN), None).expect("issue credential");
    let app = app(dir.path(), Some("tok"));
    (dir, app, secret)
}

fn send(dir: &std::path::Path, body: &str) -> i64 {
    let conn = db::open(&Paths::from_root(dir)).expect("open writer");
    channel::send(
        &conn,
        &pen(SENDER),
        &ChannelKey::new(CHANNEL).unwrap(),
        body,
        None,
    )
    .expect("send")
    .seq
}

async fn open(
    app: &axum::Router,
    uri: &str,
    identity: Option<(&str, &str)>,
    last_event_id: Option<&str>,
) -> Response {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    if let Some((from, auth)) = identity {
        builder = builder
            .header("X-Stet-From", from)
            .header("X-Stet-Auth", auth);
    }
    if let Some(id) = last_event_id {
        builder = builder.header("Last-Event-ID", id);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .expect("http request")
}

async fn next_event(stream: &mut BodyDataStream, buffer: &mut String) -> String {
    loop {
        if let Some(end) = buffer.find("\n\n") {
            let frame = buffer[..end + 2].to_string();
            buffer.drain(..end + 2);
            return frame;
        }
        let chunk = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .expect("timed out waiting for an SSE frame")
            .expect("stream ended")
            .expect("body chunk");
        buffer.push_str(&String::from_utf8_lossy(&chunk));
    }
}

fn frame_field<'a>(frame: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}:");
    frame
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(str::trim))
}

fn frame_json(frame: &str) -> serde_json::Value {
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:").map(str::trim))
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::from_str(&data).expect("event data is JSON")
}

fn receipts(dir: &std::path::Path, seq: i64) -> (Option<String>, Option<String>) {
    let conn = db::open(&Paths::from_root(dir)).expect("open");
    conn.query_row(
        "SELECT d.presented_at, d.fetched_at
           FROM channel_delivery d JOIN pen p ON p.id = d.pen_id
          WHERE d.seq = ?1 AND p.name = ?2",
        rusqlite::params![seq, PEN],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .expect("delivery row")
}

#[tokio::test]
async fn stream_needs_a_proven_pen_and_a_valid_cursor() {
    let (_dir, app, secret) = setup();

    let response = open(&app, "/channels/stream", None, None).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body:?}");

    let response = open(&app, "/channels/stream", Some((PEN, "wrong")), None).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body:?}");

    let response = open(
        &app,
        "/channels/stream?after=not-a-number",
        Some((PEN, &secret)),
        None,
    )
    .await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");

    let response = open(
        &app,
        "/channels/stream",
        Some((PEN, &secret)),
        Some("not-a-number"),
    )
    .await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
}

#[tokio::test]
async fn stream_replays_after_a_cursor_without_moving_receipts() {
    let (dir, app, secret) = setup();
    let one = send(dir.path(), "one");
    let two = send(dir.path(), "two");
    let response = open(
        &app,
        &format!("/channels/stream?after={one}"),
        Some((PEN, &secret)),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream",
        "the stream has the SSE content type"
    );
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let frame = next_event(&mut stream, &mut buffer).await;
    let expected = two.to_string();
    assert_eq!(frame_field(&frame, "id"), Some(expected.as_str()));
    let doc = frame_json(&frame);
    assert_eq!(doc["seq"], serde_json::json!(two));
    assert_eq!(doc["body"], serde_json::json!("two"));
    assert_eq!(doc["pruned"], serde_json::json!(false));
    assert_eq!(
        receipts(dir.path(), two),
        (None, None),
        "delivery moved no presented_at and no fetched_at"
    );
    let unread =
        channel::unread(&db::open(&Paths::from_root(dir.path())).unwrap(), &pen(PEN)).unwrap();
    assert_eq!(unread[0].count, 2, "still unread after watching the stream");
    drop(stream);
}

#[tokio::test]
async fn last_event_id_resumes_and_query_after_wins() {
    let (dir, app, secret) = setup();
    let one = send(dir.path(), "one");
    let two = send(dir.path(), "two");

    let response = open(
        &app,
        "/channels/stream",
        Some((PEN, &secret)),
        Some(&one.to_string()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let frame = next_event(&mut stream, &mut buffer).await;
    let expected = two.to_string();
    assert_eq!(frame_field(&frame, "id"), Some(expected.as_str()));
    drop(stream);

    let response = open(
        &app,
        "/channels/stream?after=0",
        Some((PEN, &secret)),
        Some(&one.to_string()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let frame = next_event(&mut stream, &mut buffer).await;
    let expected = one.to_string();
    assert_eq!(
        frame_field(&frame, "id"),
        Some(expected.as_str()),
        "?after= is explicit and overrides Last-Event-ID"
    );
    drop(stream);
}

#[tokio::test]
async fn stream_without_a_cursor_starts_at_head_and_then_delivers_new_messages() {
    let (dir, app, secret) = setup();
    let old = send(dir.path(), "old");
    let response = open(&app, "/channels/stream", Some((PEN, &secret)), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let quiet = tokio::time::timeout(Duration::from_millis(300), stream.next()).await;
    assert!(
        quiet.is_err(),
        "a fresh stream does not replay old messages"
    );

    let new = send(dir.path(), "new");
    let frame = next_event(&mut stream, &mut buffer).await;
    let expected = new.to_string();
    assert_eq!(frame_field(&frame, "id"), Some(expected.as_str()));
    assert_ne!(new, old);
    let doc = frame_json(&frame);
    assert_eq!(doc["seq"], serde_json::json!(new));
    assert_eq!(doc["body"], serde_json::json!("new"));
    assert_eq!(receipts(dir.path(), new), (None, None));
    drop(stream);
}

#[tokio::test]
async fn pruned_text_is_an_explicit_frame_not_a_gap() {
    let (dir, app, secret) = setup();
    let seq = send(dir.path(), "will be pruned");
    {
        let conn = db::open(&Paths::from_root(dir.path())).unwrap();
        conn.execute(
            "UPDATE channel_message SET body = '', pruned_at = datetime('now') WHERE seq = ?1",
            [seq],
        )
        .unwrap();
    }
    let response = open(&app, "/channels/stream?after=0", Some((PEN, &secret)), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let frame = next_event(&mut stream, &mut buffer).await;
    let expected = seq.to_string();
    assert_eq!(frame_field(&frame, "id"), Some(expected.as_str()));
    let doc = frame_json(&frame);
    assert_eq!(doc["seq"], serde_json::json!(seq));
    assert_eq!(doc["body"], serde_json::json!(""));
    assert_eq!(doc["pruned"], serde_json::json!(true));
    assert!(doc["pruned_at"].is_string(), "{doc}");
    assert_eq!(
        receipts(dir.path(), seq),
        (None, None),
        "the receipt survives pruning and the stream moves nothing"
    );
    drop(stream);
}
