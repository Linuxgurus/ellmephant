use ellmephant::embed::Embedder;
use ellmephant::embed::e5::Options as E5Options;
use ellmephant::embed::qwen3::Options;

#[test]
fn options_default_to_the_documented_model_and_chunk_length() {
    let opts = Options::new(1024, "cpu", "bf16", "");
    assert_eq!(opts.model_id, ellmephant::embed::qwen3::MODEL_ID);
    assert_eq!(opts.dim, 1024);
    assert_eq!(opts.device, "cpu");
    assert_eq!(opts.precision, "bf16");
    assert_eq!(opts.max_len, 512);
}

#[test]
fn e5_options_default_to_the_documented_model_and_chunk_length() {
    let opts = E5Options::new(768, "cpu", "bf16");
    assert_eq!(opts.model_id, ellmephant::embed::e5::MODEL_ID);
    assert_eq!(opts.dim, 768);
    assert_eq!(opts.max_len, 512);
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
#[ignore = "needs downloaded Qwen3 weights (ELLMEPHANT_TEST_MODEL_DIR)"]
fn qwen3_is_deterministic_normalised_and_self_similar() {
    let dir = std::env::var("ELLMEPHANT_TEST_MODEL_DIR")
        .expect("set ELLMEPHANT_TEST_MODEL_DIR to a flat weights dir");
    let text =
        std::env::var("ELLMEPHANT_TEST_TEXT").unwrap_or_else(|_| "the quick brown fox".into());

    let opts = Options::new(1024, "cpu", "bf16", "");
    let embedder = ellmephant::embed::qwen3::Qwen3Embedder::load(std::path::Path::new(&dir), &opts)
        .expect("load encoder");

    let a = embedder.embed_one(&text).expect("embed a");
    let b = embedder.embed_one(&text).expect("embed b");
    assert_eq!(a.len(), 1024, "Qwen3-Embedding-0.6B is 1024-d");
    assert_eq!(a, b, "same text must give the same vector");

    let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "expected unit norm, got {norm}");
    assert!(
        (cosine(&a, &b) - 1.0).abs() < 1e-4,
        "self-cosine should be ~1"
    );

    let c = embedder
        .embed_one("a completely unrelated sentence")
        .unwrap();
    assert!(
        cosine(&a, &c) < 0.999,
        "unrelated text should not be identical"
    );
}

#[test]
#[ignore = "needs downloaded multilingual-e5-base weights (ELLMEPHANT_TEST_E5_MODEL_DIR)"]
fn e5_is_deterministic_normalised_and_prefixed() {
    let dir = std::env::var("ELLMEPHANT_TEST_E5_MODEL_DIR")
        .expect("set ELLMEPHANT_TEST_E5_MODEL_DIR to a flat weights dir");
    let opts = E5Options::new(768, "cpu", "f32");
    let embedder = ellmephant::embed::e5::E5Embedder::load(std::path::Path::new(&dir), &opts)
        .expect("load encoder");

    let a = embedder.embed_one("the quick brown fox").expect("embed a");
    let b = embedder.embed_one("the quick brown fox").expect("embed b");
    assert_eq!(a.len(), 768);
    assert_eq!(a, b);
    let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "expected unit norm, got {norm}");

    let query = embedder.embed_query("the quick brown fox").expect("query");
    assert_eq!(query.len(), 768);
    assert!(
        cosine(&a, &query) > 0.8,
        "query and passage of the same text should be close: {}",
        cosine(&a, &query)
    );
    let unrelated = embedder
        .embed_one("a completely unrelated sentence")
        .unwrap();
    assert!(cosine(&a, &unrelated) < 0.95);
    assert!(
        cosine(
            &query,
            &embedder.embed_query("the quick brown fox").unwrap()
        ) > 0.9999
    );
}

#[test]
#[cfg(feature = "encoder")]
#[ignore = "needs a local Qwen3 GGUF file (ELLMEPHANT_TEST_GGUF)"]
fn qwen3_gguf_is_deterministic_normalised_and_chunks() {
    use ellmephant::embed::qwen3_gguf::{Options as GgufOptions, Qwen3GgufEmbedder};
    let path = std::env::var("ELLMEPHANT_TEST_GGUF").expect("set ELLMEPHANT_TEST_GGUF");
    let opts = GgufOptions::new("test-gguf", 1024, "cpu", "");
    let embedder =
        Qwen3GgufEmbedder::load(std::path::Path::new(&path), &opts).expect("load gguf embedder");
    let a = embedder.embed_one("the quick brown fox").expect("embed a");
    let b = embedder.embed_one("the quick brown fox").expect("embed b");
    assert_eq!(a.len(), 1024);
    assert_eq!(a, b);
    let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "expected unit norm, got {norm}");
    let c = embedder
        .embed_one("a completely unrelated sentence")
        .unwrap();
    assert!(cosine(&a, &c) < 0.999);

    let long = "word ".repeat(1200);
    let chunks = embedder
        .chunk_document("some-key", "Some title", &long)
        .expect("chunk");
    assert!(chunks.len() > 1, "long body must split: {}", chunks.len());
    assert!(
        chunks
            .iter()
            .all(|c| c.starts_with("some-key\nSome title\n"))
    );
}
