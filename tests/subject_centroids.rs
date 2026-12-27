mod common;

use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::Embedder;
use ellmephant::error::Result;
use ellmephant::index::vec;
use ellmephant::model::Spec;
use ellmephant::names::{Key, Pen};
use ellmephant::ops;
use ellmephant::store::consolidator::{self, SplitPart};
use ellmephant::store::session::Session;
use ellmephant::store::subject::filing::{self, Request};
use ellmephant::store::{self, Memory, Patch};
use ellmephant::store::{config, expire, short_term_vec};
use rusqlite::Connection;

const DIM: usize = 4;
const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

struct VecEmbedder;

impl Embedder for VecEmbedder {
    fn dim(&self) -> usize {
        DIM
    }

    fn model_id(&self) -> &str {
        "vec-test-v1"
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| one_vec(t)).collect())
    }
}

fn one_vec(text: &str) -> Vec<f32> {
    if text.contains("V_A_010") {
        return vec![0.9, 0.435_889_9, 0.0, 0.0];
    }
    if text.contains("V_NEAR_A") {
        return vec![0.980_066_6, 0.198_669_3, 0.0, 0.0];
    }
    if text.contains("V_AMBIG") {
        return vec![INV_SQRT2, INV_SQRT2, 0.0, 0.0];
    }
    if text.contains("V_A") {
        return vec![1.0, 0.0, 0.0, 0.0];
    }
    if text.contains("V_B") {
        return vec![0.0, 1.0, 0.0, 0.0];
    }
    if text.contains("V_C") {
        return vec![0.0, 0.0, 1.0, 0.0];
    }
    vec![0.0, 0.0, 0.0, 1.0]
}

struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    conn: Connection,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::from_root(dir.path());
        let conn = db::open(&paths).expect("open");
        Self {
            _dir: dir,
            paths,
            conn,
        }
    }

    fn session(&self) -> Session {
        let cfg = Config {
            model: "vec-test-v1".to_string(),
            dim: DIM,
            ..Config::default()
        };
        cfg.validate().expect("valid config");
        let spec = Spec::from_config(&cfg, &self.paths);
        Session::open(self.paths.clone(), cfg, spec)
            .expect("open session")
            .with_embedder(Box::new(VecEmbedder))
    }
}

fn key(s: &str) -> Key {
    Key::new(s).expect("key")
}

fn pen(s: &str) -> Pen {
    Pen::new(s).expect("pen")
}

fn add(conn: &Connection, k: &str, body: &str, subject: Option<&str>) {
    store::add(
        conn,
        &Memory {
            key: key(k),
            title: k.to_string(),
            body: body.to_string(),
            subject_key: subject.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("add");
    common::settle(conn, &VecEmbedder);
}

fn rewrite(conn: &Connection, k: &str, body: &str) {
    store::merge(
        conn,
        &Patch {
            key: Some(key(k)),
            body: Some(body.to_string()),
            ..Default::default()
        },
    )
    .expect("rewrite");
    common::settle(conn, &VecEmbedder);
}

fn subject_row(conn: &Connection, subject_key: &str) -> (i64, Option<Vec<f32>>) {
    let (id, blob, n): (i64, Option<Vec<u8>>, Option<i64>) = conn
        .query_row(
            "SELECT id, embedding, n FROM subject WHERE key = ?1",
            [subject_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("subject");
    let _ = n;
    (id, blob.map(|b| vec::from_blob(&b)))
}

fn subject_embedding(conn: &Connection, subject_key: &str) -> Option<Vec<f32>> {
    subject_row(conn, subject_key).1
}

fn subject_n(conn: &Connection, subject_key: &str) -> Option<i64> {
    conn.query_row("SELECT n FROM subject WHERE key = ?1", [subject_key], |r| {
        r.get(0)
    })
    .expect("n")
}

fn approx(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b) {
        assert!((x - y).abs() < 1e-4, "{a:?} != {b:?}");
    }
}

fn expected_centroid(conn: &Connection, subject_key: &str) -> (Option<Vec<f32>>, i64) {
    let id: i64 = conn
        .query_row(
            "SELECT id FROM subject WHERE key = ?1",
            [subject_key],
            |r| r.get(0),
        )
        .expect("subject id");
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM memory
                  WHERE subject_id = ?1
                    AND (keep_until IS NULL OR keep_until > datetime('now'))",
            )
            .unwrap();
        stmt.query_map([id], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let live = ids.len() as i64;
    let mut sum: Option<Vec<f32>> = None;
    for memory_id in ids {
        if let Some(v) = vec::get(conn, memory_id).expect("vec") {
            match &mut sum {
                None => sum = Some(v),
                Some(acc) => {
                    for (a, b) in acc.iter_mut().zip(v) {
                        *a += b;
                    }
                }
            }
        }
    }
    let embedding = sum.map(|mut s| {
        for x in &mut s {
            *x /= live.max(1) as f32;
        }
        ellmephant::embed::l2_normalize(&mut s);
        s
    });
    (embedding, live)
}

fn assert_centroid(conn: &Connection, subject_key: &str) {
    let (expected, count) = expected_centroid(conn, subject_key);
    match (subject_embedding(conn, subject_key), expected) {
        (None, None) => {}
        (Some(actual), Some(expected)) => approx(&actual, &expected),
        (actual, expected) => {
            panic!("centroid mismatch for {subject_key}: {actual:?} vs {expected:?}")
        }
    }
    assert_eq!(
        subject_n(conn, subject_key),
        Some(count),
        "live member count for {subject_key}"
    );
}

fn enable(conn: &Connection) {
    config::set(conn, filing::ENABLED_CONFIG_KEY, "true", Some("test")).unwrap();
}

#[test]
fn centroid_is_normalised_mean_and_maintained_across_mutation_paths() {
    let f = Fixture::new();
    let c = &f.conn;
    add(c, "one", "V_A body", Some("jane"));
    approx(
        &subject_embedding(c, "jane").unwrap(),
        &[1.0, 0.0, 0.0, 0.0],
    );
    assert_eq!(subject_n(c, "jane"), Some(1));
    add(c, "two", "V_B body", Some("jane"));
    approx(
        &subject_embedding(c, "jane").unwrap(),
        &[INV_SQRT2, INV_SQRT2, 0.0, 0.0],
    );
    assert_eq!(subject_n(c, "jane"), Some(2));
    rewrite(c, "one", "V_C body");
    approx(
        &subject_embedding(c, "jane").unwrap(),
        &[0.0, INV_SQRT2, INV_SQRT2, 0.0],
    );
    assert_centroid(c, "jane");

    add(c, "wide", "V_A\nV_B", Some("split-subject"));
    let parts = vec![
        SplitPart {
            key: key("wide-a"),
            title: "Wide A".into(),
            body: "V_A".into(),
            tags: None,
        },
        SplitPart {
            key: key("wide-b"),
            title: "Wide B".into(),
            body: "V_B".into(),
            tags: None,
        },
    ];
    consolidator::split(c, &key("wide"), parts, Some(&pen("tester"))).expect("split");
    common::settle(c, &VecEmbedder);
    assert_eq!(subject_n(c, "split-subject"), Some(3));
    assert_centroid(c, "split-subject");

    add(c, "rebal-from", "V_A\nV_B", Some("from-subject"));
    add(c, "rebal-to", "V_C", Some("to-subject"));
    consolidator::rebalance(
        c,
        &key("rebal-from"),
        &key("rebal-to"),
        "V_B",
        Some(&pen("tester")),
    )
    .expect("rebalance");
    common::settle(c, &VecEmbedder);
    assert_centroid(c, "from-subject");
    assert_centroid(c, "to-subject");

    add(c, "survivor", "V_A base", Some("survivor-subject"));
    add(c, "absorbed", "V_B extra", Some("absorbed-subject"));
    store::links::merge_into(c, &key("absorbed"), &key("survivor"), Some(&pen("tester")))
        .expect("merge");
    common::settle(c, &VecEmbedder);
    assert_centroid(c, "survivor-subject");
    assert_centroid(c, "absorbed-subject");
    assert_eq!(subject_n(c, "absorbed-subject"), Some(0));
    assert!(subject_embedding(c, "absorbed-subject").is_none());
}

#[test]
fn delete_and_expiry_clear_or_refresh_centroids_and_legacy_null_is_excluded() {
    let f = Fixture::new();
    let c = &f.conn;
    add(c, "legacy", "V_A legacy", None);
    let legacy_subject: Option<i64> = c
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'legacy'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(legacy_subject, None);
    assert_eq!(
        c.query_row("SELECT count(*) FROM subject", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );

    add(c, "other", "V_B other", Some("other"));
    approx(
        &subject_embedding(c, "other").unwrap(),
        &[0.0, 1.0, 0.0, 0.0],
    );

    add(c, "attached", "V_A attached", Some("legacy"));
    let legacy_id: Option<i64> = c
        .query_row(
            "SELECT subject_id FROM memory WHERE key = 'legacy'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(legacy_id.is_some());
    assert_eq!(subject_n(c, "legacy"), Some(2));
    assert_centroid(c, "legacy");
    approx(
        &subject_embedding(c, "other").unwrap(),
        &[0.0, 1.0, 0.0, 0.0],
    );

    add(c, "solo", "V_C solo", Some("solo"));
    store::delete(c, &key("solo"), Some(&pen("tester"))).expect("delete");
    assert_eq!(subject_n(c, "solo"), Some(0));
    assert!(subject_embedding(c, "solo").is_none());

    add(c, "old-row", "V_B old", Some("expiring"));
    c.execute(
        "UPDATE memory SET keep_until = datetime('now', '-1 hour') WHERE key = 'old-row'",
        [],
    )
    .unwrap();
    assert_eq!(expire::sweep(c).expect("sweep"), 1);
    assert_eq!(subject_n(c, "expiring"), Some(0));
    assert!(subject_embedding(c, "expiring").is_none());
}

#[test]
fn group_combined_embedding_reuses_stored_vectors_and_encodes_missing_on_demand() {
    let f = Fixture::new();
    let c = &f.conn;
    enable(c);
    add(c, "alpha-row", "V_A alpha", Some("alpha"));
    add(c, "beta-row", "V_B beta", Some("beta"));
    short_term_vec::ensure(c, DIM).expect("short_term_vec");
    c.execute(
        "INSERT INTO short_term (information, subject_key, facts, pen, kind, status, group_id)
         VALUES ('fact one V_A', 'alpha', '[\"fact one V_A\"]', 'tester', 'remember', 'pending', 'g-1')",
        [],
    )
    .unwrap();
    let first = c.last_insert_rowid();
    c.execute(
        "INSERT INTO short_term (information, subject_key, facts, pen, kind, status, group_id)
         VALUES ('fact two V_B', 'alpha', '[\"fact two V_B\"]', 'tester', 'remember', 'pending', 'g-1')",
        [],
    )
    .unwrap();
    let tx = c.unchecked_transaction().unwrap();
    short_term_vec::upsert(&tx, first, &[1.0, 0.0, 0.0, 0.0]).unwrap();
    tx.commit().unwrap();

    let embedder = VecEmbedder;
    let via_group = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            group_id: Some("g-1".into()),
            ..Default::default()
        },
    )
    .expect("group match");
    approx(&via_group.embedding, &[INV_SQRT2, INV_SQRT2, 0.0, 0.0]);
    assert_eq!(via_group.candidates.len(), 2);
    assert_eq!(via_group.candidates[0].key, "alpha");
    assert_eq!(via_group.candidates[1].key, "beta");
    assert_eq!(via_group.candidates[0].memory_count, 1);
    assert!((via_group.candidates[0].distance - 0.292_893_2).abs() < 1e-4);
    assert!(!via_group.high_match, "equal candidates have zero margin");

    let via_facts = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A".into(), "V_B".into()],
            ..Default::default()
        },
    )
    .expect("facts match");
    approx(&via_facts.embedding, &via_group.embedding);
}

#[test]
fn high_match_threshold_and_margin_are_configurable_and_fallbacks_apply() {
    let f = Fixture::new();
    let c = &f.conn;
    let embedder = VecEmbedder;
    add(c, "alpha-row", "V_A alpha", Some("alpha"));
    add(c, "beta-row", "V_B beta", Some("beta"));
    enable(c);

    let high = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect("high");
    assert!(high.high_match);
    assert_eq!(high.basis, filing::BASIS_EMBEDDING_MATCH);
    assert_eq!(high.chosen_key, "alpha");
    assert_eq!(high.chosen_id, high.candidates[0].id.into());
    assert!(!high.would_create);
    assert_eq!(high.threshold, 0.30);
    assert_eq!(high.margin, 0.05);

    let close = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A_010 fact".into()],
            subject_key: Some("fallback-key".into()),
            ..Default::default()
        },
    )
    .expect("close");
    assert!(close.high_match, "distance 0.1 is inside seeded 0.30");

    config::set(c, filing::MAX_DISTANCE_CONFIG_KEY, "0.05", Some("test")).unwrap();
    let low = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A_010 fact".into()],
            subject_key: Some("fallback-key".into()),
            ..Default::default()
        },
    )
    .expect("low");
    assert!(!low.high_match);
    assert_eq!(low.basis, filing::BASIS_PROVIDED_KEY);
    assert_eq!(low.chosen_key, "fallback-key");
    assert_eq!(low.chosen_id, None);
    assert!(low.would_create);
    config::set(c, filing::MAX_DISTANCE_CONFIG_KEY, "0.30", Some("test")).unwrap();

    let provided_existing = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_C far".into()],
            subject_key: Some("beta".into()),
            ..Default::default()
        },
    )
    .expect("provided existing");
    assert!(!provided_existing.high_match);
    assert_eq!(provided_existing.basis, filing::BASIS_PROVIDED_KEY);
    assert_eq!(provided_existing.chosen_key, "beta");
    assert!(provided_existing.chosen_id.is_some());
    assert!(!provided_existing.would_create);

    let beta_id = provided_existing.chosen_id.unwrap();
    let provided_id = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_C far".into()],
            subject_id: Some(beta_id),
            ..Default::default()
        },
    )
    .expect("provided id");
    assert_eq!(provided_id.basis, filing::BASIS_PROVIDED_ID);
    assert_eq!(provided_id.chosen_key, "beta");
    assert_eq!(provided_id.chosen_id, Some(beta_id));

    let invalid = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_C far".into()],
            subject_key: Some("Bad Key / nope".into()),
            ..Default::default()
        },
    )
    .expect_err("invalid provided key refused");
    assert!(invalid.to_string().contains("subject_key"), "{invalid}");
}

#[test]
fn ambiguous_low_margin_generated_slug_and_collision_lookup_branches() {
    let f = Fixture::new();
    let c = &f.conn;
    let embedder = VecEmbedder;
    add(c, "alpha-row", "V_A alpha", Some("alpha"));
    add(c, "twin-row", "V_A twin", Some("twin"));
    enable(c);
    let ambig = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            subject_key: Some("twin".into()),
            ..Default::default()
        },
    )
    .expect("ambig");
    assert!(!ambig.high_match, "two identical centroids are ambiguous");
    assert_eq!(ambig.basis, filing::BASIS_PROVIDED_KEY);
    assert_eq!(ambig.chosen_key, "twin");

    let generated = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["Zanzibar gateway fact V_C".into()],
            ..Default::default()
        },
    )
    .expect("generated");
    assert!(!generated.high_match);
    assert_eq!(generated.basis, filing::BASIS_GENERATED);
    assert_eq!(generated.chosen_key, "zanzibar-gateway-fact-v-c");
    assert_eq!(generated.chosen_id, None);
    assert!(generated.would_create);

    let existing_id = store::subject::mint(c, "zanzibar-gateway-fact-v-c").unwrap();
    let collision = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["Zanzibar gateway fact V_C".into()],
            ..Default::default()
        },
    )
    .expect("collision");
    assert_eq!(collision.basis, filing::BASIS_GENERATED);
    assert_eq!(collision.chosen_key, "zanzibar-gateway-fact-v-c");
    assert_eq!(collision.chosen_id, Some(existing_id));
    assert!(!collision.would_create);

    let f2 = Fixture::new();
    add(&f2.conn, "alpha-row", "V_A alpha", Some("alpha"));
    add(&f2.conn, "near-row", "V_NEAR_A near", Some("near"));
    enable(&f2.conn);
    let near = filing::match_request(
        &f2.conn,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            subject_key: Some("alpha".into()),
            ..Default::default()
        },
    )
    .expect("near");
    assert!(!near.high_match, "distance margin is below seeded margin");
    assert!((near.candidates[0].distance).abs() < 1e-4);
    assert!((near.candidates[1].distance - 0.019_933).abs() < 1e-3);
    assert_eq!(near.candidates[1].key, "near");
    config::set(
        &f2.conn,
        filing::MIN_MARGIN_CONFIG_KEY,
        "0.01",
        Some("test"),
    )
    .unwrap();
    let relaxed = filing::match_request(
        &f2.conn,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect("relaxed");
    assert!(relaxed.high_match, "margin threshold is configurable");
    assert_eq!(relaxed.basis, filing::BASIS_EMBEDDING_MATCH);
    assert_eq!(relaxed.chosen_key, "alpha");
}

#[test]
fn subject_match_enabled_parses_only_exact_true_or_one() {
    let f = Fixture::new();
    let c = &f.conn;
    let embedder = VecEmbedder;
    add(c, "alpha-row", "V_A alpha", Some("alpha"));

    config::unset(c, filing::ENABLED_CONFIG_KEY).unwrap();
    let absent = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect("absent is off");
    assert_eq!(absent.basis, filing::BASIS_DISABLED);
    assert!(!absent.high_match);

    for value in ["0", "false", "TRUE", "yes", "on"] {
        config::define(
            c,
            config::ConfigSpec {
                key: filing::ENABLED_CONFIG_KEY,
                value,
                source: "test",
            },
        )
        .unwrap();
        let matched = filing::match_request(
            c,
            Some(&embedder),
            &Request {
                facts: vec!["V_A fact".into()],
                ..Default::default()
            },
        )
        .expect("off parse");
        assert_eq!(matched.basis, filing::BASIS_DISABLED, "value {value}");
        assert!(!matched.high_match, "value {value}");
    }
    for value in ["true", "1"] {
        config::define(
            c,
            config::ConfigSpec {
                key: filing::ENABLED_CONFIG_KEY,
                value,
                source: "test",
            },
        )
        .unwrap();
        let matched = filing::match_request(
            c,
            Some(&embedder),
            &Request {
                facts: vec!["V_A fact".into()],
                ..Default::default()
            },
        )
        .expect("on parse");
        assert_eq!(
            matched.basis,
            filing::BASIS_EMBEDDING_MATCH,
            "value {value}"
        );
        assert!(matched.high_match, "value {value}");
    }
}

#[test]
fn enabled_match_refuses_missing_or_unparseable_thresholds_naming_the_key() {
    let f = Fixture::new();
    let c = &f.conn;
    let embedder = VecEmbedder;
    add(c, "alpha-row", "V_A alpha", Some("alpha"));
    enable(c);

    config::unset(c, filing::MAX_DISTANCE_CONFIG_KEY).unwrap();
    let err = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect_err("missing max distance must refuse");
    assert!(
        err.to_string().contains(filing::MAX_DISTANCE_CONFIG_KEY),
        "{err}"
    );
    let err = filing::filing_decision(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect_err("filing refuses missing max distance");
    assert!(
        err.to_string().contains(filing::MAX_DISTANCE_CONFIG_KEY),
        "{err}"
    );
    assert!(err.to_string().contains("no default"), "{err}");

    config::define(
        c,
        config::ConfigSpec {
            key: filing::MAX_DISTANCE_CONFIG_KEY,
            value: "0.30",
            source: "test",
        },
    )
    .unwrap();
    config::unset(c, filing::MIN_MARGIN_CONFIG_KEY).unwrap();
    let err = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect_err("missing min margin must refuse");
    assert!(
        err.to_string().contains(filing::MIN_MARGIN_CONFIG_KEY),
        "{err}"
    );

    config::define(
        c,
        config::ConfigSpec {
            key: filing::MIN_MARGIN_CONFIG_KEY,
            value: "nope",
            source: "test",
        },
    )
    .unwrap();
    let err = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect_err("unparseable min margin must refuse");
    assert!(
        err.to_string().contains(filing::MIN_MARGIN_CONFIG_KEY),
        "{err}"
    );

    config::set(c, filing::MAX_DISTANCE_CONFIG_KEY, "nope", Some("test")).unwrap();
    config::set(c, filing::MIN_MARGIN_CONFIG_KEY, "0.05", Some("test")).unwrap();
    let err = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect_err("unparseable max distance must refuse");
    assert!(
        err.to_string().contains(filing::MAX_DISTANCE_CONFIG_KEY),
        "{err}"
    );
}

#[test]
fn disabled_off_rejects_distance_zero_provided_key_resolves_and_no_slug_is_minted() {
    let f = Fixture::new();
    let c = &f.conn;
    let embedder = VecEmbedder;
    add(c, "alpha-row", "V_A alpha", Some("alpha"));
    add(c, "beta-row", "V_B beta", Some("beta"));
    config::set(c, filing::ENABLED_CONFIG_KEY, "0", Some("test")).unwrap();
    config::set(c, filing::MAX_DISTANCE_CONFIG_KEY, "2.0", Some("test")).unwrap();
    config::set(c, filing::MIN_MARGIN_CONFIG_KEY, "0.0", Some("test")).unwrap();

    let off = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            ..Default::default()
        },
    )
    .expect("disabled read-only");
    assert!(!off.high_match, "distance 0 must not bind while off");
    assert_eq!(off.basis, filing::BASIS_DISABLED);
    assert_eq!(off.chosen_id, None);
    assert_eq!(off.chosen_key, "");
    assert!(off.would_create);
    assert_eq!(off.candidates[0].key, "alpha");
    assert!(off.candidates[0].distance < 1e-4);

    let provided = filing::match_request(
        c,
        Some(&embedder),
        &Request {
            facts: vec!["V_A fact".into()],
            subject_key: Some("beta".into()),
            ..Default::default()
        },
    )
    .expect("provided key read-only");
    assert_eq!(provided.basis, filing::BASIS_DISABLED);
    assert_eq!(provided.chosen_id, None);
    assert_eq!(provided.chosen_key, "beta");
    assert!(!provided.would_create);

    let session = f.session();
    let caller = pen("tester");
    let abstain = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("no-slug-row")),
                title: Some("No slug".into()),
                body: Some("V_C body".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["Zanzibar gateway fact V_B".into()],
                ..Default::default()
            },
        },
    )
    .expect("disabled filing abstains");
    assert_eq!(abstain.subject_id, None);
    assert_eq!(abstain.subject_key, None);
    assert!(!abstain.subject_created);
    assert!(
        !abstain.queued,
        "filing verb sync-encodes the memory document"
    );
    assert!(abstain.embedding.is_some());
    let matched = abstain.subject_match.clone().expect("match evidence");
    assert_eq!(matched.basis, filing::BASIS_DISABLED);
    assert!(!matched.high_match);
    assert_eq!(matched.chosen_id, None);
    assert_eq!(matched.chosen_key, "");
    assert!(matched.would_create);

    let conn = db::open_read_only(&f.paths).expect("read");
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(subjects, 2, "no generated slug was minted");
    let minted: i64 = conn
        .query_row(
            "SELECT count(*) FROM subject WHERE key LIKE 'zanzibar%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(minted, 0);

    let beta_id: i64 = conn
        .query_row("SELECT id FROM subject WHERE key = 'beta'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let filed = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("provided-row")),
                title: Some("Provided".into()),
                body: Some("V_C body".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["V_C far".into()],
                subject_key: Some("beta".into()),
                ..Default::default()
            },
        },
    )
    .expect("provided key resolves while off");
    assert_eq!(filed.subject_id, Some(beta_id));
    assert_eq!(filed.subject_key.as_deref(), Some("beta"));
    assert!(!filed.subject_created);
    let matched = filed.subject_match.clone().expect("match evidence");
    assert_eq!(matched.basis, filing::BASIS_PROVIDED_KEY);
    assert_eq!(matched.chosen_id, Some(beta_id));
    assert_eq!(matched.chosen_key, "beta");
    assert!(!matched.would_create);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM subject", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2,
        "provided key reused, nothing minted"
    );
}

#[test]
fn filing_write_embeds_synchronously_refreshes_centroid_and_records_audit_without_bodies() {
    let f = Fixture::new();
    let session = f.session();
    session
        .config_set(filing::ENABLED_CONFIG_KEY, "true", Some("test"))
        .unwrap();
    let caller = pen("tester");
    let setup = ops::memory_upsert(
        &session,
        &caller,
        ops::Upsert {
            patch: Patch {
                key: Some(key("alpha-row")),
                title: Some("Alpha".into()),
                body: Some("V_A existing".into()),
                subject_key: Some("alpha".into()),
                ..Default::default()
            },
            credit: None,
        },
    )
    .expect("setup");
    assert!(setup.embedding.is_none());
    assert!(setup.queued, "generic upsert never embeds synchronously");
    let vector = session.sync_embed_memory(&setup.key).expect("setup embed");
    approx(&vector, &[1.0, 0.0, 0.0, 0.0]);
    let alpha_id = setup.subject_id.expect("alpha subject");

    let filed = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("filed-row")),
                title: Some("Filed".into()),
                body: Some("V_A filed body marker".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["V_A fact".into()],
                ..Default::default()
            },
        },
    )
    .expect("filing write");
    assert_eq!(filed.subject_id, Some(alpha_id));
    assert_eq!(filed.subject_key.as_deref(), Some("alpha"));
    assert!(!filed.subject_created);
    assert!(!filed.queued);
    let embedding = filed.embedding.clone().expect("sync embedding");
    approx(&embedding, &[1.0, 0.0, 0.0, 0.0]);
    let matched = filed.subject_match.clone().expect("match evidence");
    assert!(matched.high_match);
    assert_eq!(matched.basis, filing::BASIS_EMBEDDING_MATCH);
    assert_eq!(matched.chosen_key, "alpha");
    assert!(!matched.candidates.is_empty());

    let conn = db::open_read_only(&f.paths).expect("read");
    let memory_id: i64 = conn
        .query_row("SELECT id FROM memory WHERE key = 'filed-row'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let stored_vec = vec::get(&conn, memory_id).unwrap().expect("stored vector");
    approx(&stored_vec, &embedding);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM encode_queue WHERE keyslug LIKE '%filed-row%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0,
        "queued encode row is removed so the worker cannot overwrite the sync vector"
    );
    let (centroid, count) = expected_centroid(&conn, "alpha");
    approx(
        &subject_embedding(&conn, "alpha").unwrap(),
        &centroid.unwrap(),
    );
    assert_eq!(count, 2);
    assert_eq!(subject_n(&conn, "alpha"), Some(2));

    let detail: String = conn
        .query_row(
            "SELECT detail FROM record
              WHERE source = 'consolidator' AND subject = 'subject_filing'
              ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!detail.contains("filed-row"));
    assert!(!detail.contains("filed body marker"));
    let evidence: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(evidence["chosen_key"], "alpha");
    assert_eq!(evidence["basis"], "embedding_match");
    assert!(evidence["candidates"].is_array());
    assert_eq!(evidence["candidates"][0]["key"], "alpha");
    assert!(evidence["candidates"][0]["distance"].is_number());

    let plain = ops::memory_upsert(
        &session,
        &caller,
        ops::Upsert {
            patch: Patch {
                key: Some(key("plain-row")),
                title: Some("Plain".into()),
                body: Some("plain body".into()),
                ..Default::default()
            },
            credit: None,
        },
    )
    .expect("plain upsert");
    assert_eq!(plain.subject_id, None);
    assert!(!plain.subject_created);
    assert!(plain.embedding.is_none());
    assert!(plain.queued);
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(subjects, 1, "generic upsert never auto-mints a subject");
}

#[test]
fn generated_filing_creates_subject_and_syncs_its_centroid() {
    let f = Fixture::new();
    let session = f.session();
    session
        .config_set(filing::ENABLED_CONFIG_KEY, "true", Some("test"))
        .unwrap();
    let caller = pen("tester");
    let filed = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("fresh-row")),
                title: Some("Fresh".into()),
                body: Some("V_B fresh body".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["Zanzibar gateway fact V_B".into()],
                ..Default::default()
            },
        },
    )
    .expect("generated filing");
    assert_eq!(
        filed.subject_key.as_deref(),
        Some("zanzibar-gateway-fact-v-b")
    );
    assert!(filed.subject_created);
    assert!(filed.subject_id.is_some());
    let matched = filed.subject_match.clone().expect("evidence");
    assert_eq!(matched.basis, filing::BASIS_GENERATED);
    assert!(matched.would_create);

    let conn = db::open_read_only(&f.paths).expect("read");
    assert_eq!(subject_n(&conn, "zanzibar-gateway-fact-v-b"), Some(1));
    approx(
        &subject_embedding(&conn, "zanzibar-gateway-fact-v-b").unwrap(),
        &[0.0, 1.0, 0.0, 0.0],
    );
}

#[test]
fn embedder_unavailable_uses_explicit_key_or_abstains_without_guessing() {
    let f = Fixture::new();
    let cfg = Config {
        model: "missing-embedder".to_string(),
        dim: DIM,
        offline: true,
        ..Config::default()
    };
    cfg.validate().expect("valid config");
    let spec = Spec::from_config(&cfg, &f.paths);
    let session = Session::open(f.paths.clone(), cfg, spec).expect("open no-embedder session");
    session
        .config_set(filing::ENABLED_CONFIG_KEY, "true", Some("test"))
        .unwrap();
    let caller = pen("tester");

    let explicit = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("no-embed-explicit")),
                title: Some("Explicit".into()),
                body: Some("V_A body".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["V_A fact".into()],
                subject_key: Some("explicit-subject".into()),
                ..Default::default()
            },
        },
    )
    .expect("explicit key works without embedder");
    assert_eq!(explicit.subject_key.as_deref(), Some("explicit-subject"));
    assert!(explicit.subject_id.is_some());
    assert!(explicit.subject_created);
    assert!(explicit.embedding.is_none());
    assert!(explicit.queued);
    let matched = explicit.subject_match.clone().expect("evidence");
    assert_eq!(matched.basis, filing::BASIS_PROVIDED_KEY);
    assert_eq!(matched.chosen_key, "explicit-subject");

    let abstain = ops::subject_filing(
        &session,
        &caller,
        ops::Filing {
            patch: Patch {
                key: Some(key("no-embed-abstain")),
                title: Some("Abstain".into()),
                body: Some("V_B body".into()),
                ..Default::default()
            },
            credit: None,
            request: Request {
                facts: vec!["Zanzibar gateway fact V_B".into()],
                ..Default::default()
            },
        },
    )
    .expect("abstains without embedder");
    assert_eq!(abstain.subject_id, None);
    assert_eq!(abstain.subject_key, None);
    assert!(!abstain.subject_created);
    assert!(abstain.embedding.is_none());
    assert!(abstain.queued);
    let matched = abstain.subject_match.clone().expect("evidence");
    assert_eq!(matched.basis, filing::BASIS_EMBEDDER_UNAVAILABLE);
    assert_eq!(matched.chosen_id, None);
    assert_eq!(matched.chosen_key, "");
    assert!(matched.would_create);

    let conn = db::open_read_only(&f.paths).expect("read");
    let subjects: i64 = conn
        .query_row("SELECT count(*) FROM subject", [], |r| r.get(0))
        .unwrap();
    assert_eq!(subjects, 1, "no subject guessed without embedder");
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM encode_queue WHERE keyslug LIKE '%no-embed-abstain%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1,
        "unembedded row stays queued for the async worker"
    );
}

mod door_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use ellmephant::http::{HttpState, LockWatch};
    use ellmephant::mcp::{MemoryServer, http_router};
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use tower::ServiceExt as _;

    fn session(paths: &Paths) -> Session {
        paths.ensure().expect("store root");
        let cfg = Config {
            model: "vec-test-v1".to_string(),
            dim: DIM,
            ..Config::default()
        };
        cfg.validate().expect("valid config");
        let spec = Spec::from_config(&cfg, paths);
        Session::open(paths.clone(), cfg, spec)
            .expect("open session")
            .with_embedder(Box::new(VecEmbedder))
    }

    fn seed(paths: &Paths) {
        let session = session(paths);
        session
            .config_set(filing::ENABLED_CONFIG_KEY, "true", Some("test"))
            .unwrap();
        let made = ops::memory_upsert(
            &session,
            &pen("tester"),
            ops::Upsert {
                patch: Patch {
                    key: Some(key("alpha-row")),
                    title: Some("Alpha".into()),
                    body: Some("V_A alpha".into()),
                    subject_key: Some("alpha".into()),
                    ..Default::default()
                },
                credit: None,
            },
        )
        .expect("seed alpha");
        session.sync_embed_memory(&made.key).expect("seed embed");
    }

    fn provision_http_identity(paths: &Paths) {
        let conn = db::open(paths).expect("open");
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind, parent_id)
             VALUES ('tester', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [],
        )
        .expect("seed pen");
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by)
             SELECT id, ?1, NULL FROM pen WHERE name = 'tester'",
            [ellmephant::store::credential::digest("secret")],
        )
        .expect("seed credential");
    }

    #[tokio::test]
    async fn mcp_subject_match_and_filing_round_trip_and_http_exposes_match_and_filing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(dir.path());
        seed(&paths);
        provision_http_identity(&paths);

        let server = MemoryServer::new(session(&paths)).with_identity("tester");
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

        let result = client
            .call_tool(
                CallToolRequestParams::new("subject_match").with_arguments(
                    serde_json::json!({ "facts": ["V_A fact"] })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .expect("tool call");
        let text = result
            .content
            .iter()
            .find_map(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(!result.is_error.unwrap_or(false), "{text}");
        let matched: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(matched["high_match"], serde_json::json!(true));
        assert_eq!(matched["basis"], serde_json::json!("embedding_match"));
        assert_eq!(matched["chosen_key"], serde_json::json!("alpha"));
        assert_eq!(matched["candidates"][0]["key"], serde_json::json!("alpha"));
        assert!(matched["embedding"].is_array());

        let filed = client
            .call_tool(
                CallToolRequestParams::new("subject_filing").with_arguments(
                    serde_json::json!({
                        "key": "mcp-filed",
                        "title": "Filed over mcp",
                        "body": "V_A mcp body",
                        "facts": ["V_A fact"]
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                ),
            )
            .await
            .expect("filing call");
        let text = filed
            .content
            .iter()
            .find_map(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(!filed.is_error.unwrap_or(false), "{text}");
        let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reply["subject_key"], serde_json::json!("alpha"));
        assert_eq!(
            reply["subject_match"]["basis"],
            serde_json::json!("embedding_match")
        );
        assert_eq!(reply["indexed"], serde_json::json!(true));
        assert_eq!(reply["queued"], serde_json::json!(false));
        assert!(reply["embedding"].is_array());

        let rejected = client
            .call_tool(
                CallToolRequestParams::new("memory_upsert").with_arguments(
                    serde_json::json!({
                        "key": "mcp-rejected",
                        "title": "Rejected",
                        "body": "body",
                        "facts": ["V_A fact"]
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                ),
            )
            .await;
        let rejected = match rejected {
            Ok(result) => {
                assert!(result.is_error.unwrap_or(false), "facts must be rejected");
                true
            }
            Err(_) => true,
        };
        assert!(rejected);
        client.cancel().await.unwrap();
        handle.await.unwrap();

        let watch = Arc::new(LockWatch::new());
        let state = HttpState::new(
            paths.clone(),
            Config::default(),
            Arc::clone(&watch),
            Instant::now(),
        );
        let app = http_router(
            MemoryServer::with_watch(Arc::new(Mutex::new(session(&paths))), watch),
            "127.0.0.1",
            state,
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/subjects/match?facts=V_A%20fact&format=json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["chosen_key"], serde_json::json!("alpha"));
        assert_eq!(body["basis"], serde_json::json!("embedding_match"));
        assert!(body["candidates"].is_array());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/subjects/filing?format=json")
                    .header("X-Stet-From", "tester")
                    .header("X-Stet-Auth", "secret")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "key": "http-filed",
                            "title": "Filed over http",
                            "body": "V_A http body",
                            "facts": ["V_A fact"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["subject_key"], serde_json::json!("alpha"));
        assert_eq!(body["queued"], serde_json::json!(false));
        assert_eq!(body["indexed"], serde_json::json!(true));
        assert_eq!(
            body["subject_match"]["basis"],
            serde_json::json!("embedding_match")
        );

        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/memory?format=json")
                    .header("X-Stet-From", "tester")
                    .header("X-Stet-Auth", "secret")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "key": "http-rejected",
                            "title": "Rejected",
                            "body": "body",
                            "facts": ["V_A fact"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
