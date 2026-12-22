use ellmephant::config::{Config, Paths};
use ellmephant::embed::{Embedder, VecSpec};
use ellmephant::mcp::MemoryServer;
use ellmephant::model::Spec;
use ellmephant::store::session::Session;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{Peer, RoleClient, ServiceExt};

const DIM: usize = 8;
const MODEL: &str = "near-marker-v1";

/// Deterministic vectors keyed by a marker word in the stored document.
struct MarkerEmbedder;

impl Embedder for MarkerEmbedder {
    fn dim(&self) -> usize {
        DIM
    }

    fn model_id(&self) -> &str {
        MODEL
    }

    fn embed(&self, texts: &[String]) -> ellmephant::error::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|text| vector_for(text)).collect())
    }
}

fn vector_for(text: &str) -> Vec<f32> {
    let mut v = vec![0.0f32; DIM];
    if text.contains("anchor") {
        v[0] = 1.0;
    } else if text.contains("edge") {
        // cosine distance 0.04 from the anchor vector: inside the 0.10 receipt threshold.
        v[0] = 0.96;
        v[1] = 0.28;
    } else if text.contains("far") {
        v[1] = 1.0;
    } else {
        v[2] = 1.0;
    }
    v
}

fn session(dir: &std::path::Path) -> Session {
    let paths = Paths::from_root(dir);
    paths.ensure().expect("create store root");
    let cfg = Config {
        model: MODEL.to_string(),
        dim: DIM,
        ..Config::default()
    };
    cfg.validate().expect("valid config");
    let spec = Spec::from_config(&cfg, &paths);
    Session::open(paths, cfg, spec)
        .expect("open store")
        .with_embedder(Box::new(MarkerEmbedder))
}

fn settle(dir: &std::path::Path) {
    ellmephant::index::vec::register_extension();
    let conn = ellmephant::db::open(&Paths::from_root(dir)).expect("open");
    let embedder = MarkerEmbedder;
    let _spec = VecSpec::of(&embedder);
    while ellmephant::store::encode::drain(&conn, &embedder, 64).expect("drain") > 0 {}
}

async fn call(
    client: &Peer<RoleClient>,
    name: &'static str,
    args: serde_json::Value,
) -> CallToolResult {
    client
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().expect("object args").clone()),
        )
        .await
        .expect("tool call")
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .find_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

fn json(result: &CallToolResult) -> serde_json::Value {
    assert!(
        !result.is_error.unwrap_or(false),
        "tool failed: {}",
        text(result)
    );
    serde_json::from_str(&text(result)).expect("json reply")
}

async fn start(
    dir: &std::path::Path,
) -> (RunningService<RoleClient, ()>, tokio::task::JoinHandle<()>) {
    let server = MemoryServer::new(session(dir)).with_identity("tester");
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

async fn seed(client: &Peer<RoleClient>, key: &str, title: &str, body: &str) -> serde_json::Value {
    json(
        &call(
            client,
            "memory_upsert",
            serde_json::json!({ "key": key, "title": title, "body": body }),
        )
        .await,
    )
}

#[tokio::test]
async fn create_near_reports_key_distance_title_and_write_still_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let (client, handle) = start(dir.path()).await;

    seed(&client, "seed-anchor", "Seed title", "anchor fact").await;
    settle(dir.path());

    let reply = seed(&client, "new-anchor", "New title", "anchor fact, rewritten").await;
    assert_eq!(reply["status"], serde_json::json!("created"));
    assert_eq!(reply["queued"], serde_json::json!(true));
    let near = reply["near"].as_array().expect("near array");
    let hit = near
        .iter()
        .find(|n| n["key"] == serde_json::json!("seed-anchor"))
        .unwrap_or_else(|| panic!("seed-anchor missing from near: {near:?}"));
    assert_eq!(hit["title"], serde_json::json!("Seed title"));
    let distance = hit["distance"].as_f64().expect("distance");
    assert!(
        distance <= 0.10,
        "distance {distance} must be within the receipt threshold"
    );
    assert!(
        !near
            .iter()
            .any(|n| n["key"] == serde_json::json!("new-anchor"))
    );

    let got = call(
        &client,
        "memory_get",
        serde_json::json!({ "key": "new-anchor" }),
    )
    .await;
    assert_eq!(
        json(&got)["body"],
        serde_json::json!("anchor fact, rewritten")
    );

    client.cancel().await.unwrap();
    handle.await.unwrap();
}

#[tokio::test]
async fn create_near_reports_at_most_three_closest_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (client, handle) = start(dir.path()).await;

    for n in 1..=4 {
        seed(
            &client,
            &format!("seed-{n}"),
            &format!("Seed {n}"),
            "anchor fact",
        )
        .await;
    }
    settle(dir.path());

    let reply = seed(&client, "fresh-anchor", "Fresh", "anchor fact again").await;
    let near = reply["near"].as_array().expect("near array");
    assert_eq!(near.len(), 3, "near is capped at three: {near:?}");
    for hit in near {
        let key = hit["key"].as_str().expect("key");
        assert!(key.starts_with("seed-"), "unexpected key {key}");
        assert!(hit["title"].is_string(), "title missing: {hit}");
        assert!(
            hit["distance"].as_f64().is_some(),
            "distance missing: {hit}"
        );
    }

    client.cancel().await.unwrap();
    handle.await.unwrap();
}

#[tokio::test]
async fn create_near_includes_a_close_but_not_identical_row() {
    let dir = tempfile::tempdir().unwrap();
    let (client, handle) = start(dir.path()).await;

    seed(&client, "edge-row", "Edge row", "edge fact").await;
    settle(dir.path());

    let reply = seed(&client, "anchor-row", "Anchor row", "anchor fact").await;
    let near = reply["near"].as_array().expect("near array");
    let hit = near
        .iter()
        .find(|n| n["key"] == serde_json::json!("edge-row"))
        .unwrap_or_else(|| panic!("edge-row missing from near: {near:?}"));
    let distance = hit["distance"].as_f64().expect("distance");
    assert!(
        distance > 0.0 && distance <= 0.10,
        "expected a small positive distance, got {distance}"
    );

    client.cancel().await.unwrap();
    handle.await.unwrap();
}

#[tokio::test]
async fn create_near_is_empty_for_an_unrelated_row() {
    let dir = tempfile::tempdir().unwrap();
    let (client, handle) = start(dir.path()).await;

    seed(&client, "seed-anchor", "Seed", "anchor fact").await;
    settle(dir.path());

    let reply = seed(&client, "far-row", "Far", "far fact").await;
    assert_eq!(reply["status"], serde_json::json!("created"));
    assert_eq!(reply["near"], serde_json::json!([]));

    client.cancel().await.unwrap();
    handle.await.unwrap();
}

#[tokio::test]
async fn updating_an_existing_row_keeps_the_reply_shape_without_near() {
    let dir = tempfile::tempdir().unwrap();
    let (client, handle) = start(dir.path()).await;

    seed(&client, "seed-anchor", "Seed", "anchor fact").await;
    settle(dir.path());
    seed(&client, "other-anchor", "Other", "anchor fact").await;
    settle(dir.path());

    let patched = json(
        &call(
            &client,
            "memory_upsert",
            serde_json::json!({ "key": "seed-anchor", "source": "cmd: revise" }),
        )
        .await,
    );
    assert_eq!(patched["status"], serde_json::json!("updated"));
    assert!(
        patched.get("near").is_none(),
        "updates are untouched by the create-only receipt: {patched}"
    );

    client.cancel().await.unwrap();
    handle.await.unwrap();
}
