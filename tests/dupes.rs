mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::index::vec;
use ellmephant::store::audience::Reader;
use ellmephant::store::{Memory, dupes};

fn memory(key: &str, title: &str, body: &str) -> Memory {
    Memory {
        key: ellmephant::names::Key::new(key).unwrap(),
        title: title.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

#[test]
fn finds_only_the_pair_inside_the_ceiling() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    let (a, _) = common::add_now(&conn, &embedder, &memory("alpha", "A", "body a")).unwrap();
    let (b, _) = common::add_now(&conn, &embedder, &memory("beta", "B", "body b")).unwrap();
    let (c, _) = common::add_now(&conn, &embedder, &memory("gamma", "C", "body c")).unwrap();

    common::in_tx(&conn, |tx| {
        vec::upsert(tx, a, "memory", "ka", &[1.0, 0.0, 0.0, 0.0]).unwrap();
        vec::upsert(tx, b, "memory", "kb", &[0.9998, 0.02, 0.0, 0.0]).unwrap();
        vec::upsert(tx, c, "memory", "kc", &[0.0, 1.0, 0.0, 0.0]).unwrap();
    });

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let p = &pairs[0];
    assert_eq!((p.key_a.as_str(), p.key_b.as_str()), ("alpha", "beta"));
    assert_eq!((p.title_a.as_str(), p.title_b.as_str()), ("A", "B"));
    assert!(p.distance < 0.01, "closer than the ceiling: {}", p.distance);

    assert!(
        dupes::find(&conn, &Reader::everything(), 0.0001, 50)
            .unwrap()
            .is_empty()
    );
    assert!(
        dupes::find(&conn, &Reader::everything(), 0.05, 0)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_pair_is_emitted_once_not_twice() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let (a, _) = common::add_now(&conn, &embedder, &memory("one", "One", "x")).unwrap();
    let (b, _) = common::add_now(&conn, &embedder, &memory("two", "Two", "y")).unwrap();
    common::in_tx(&conn, |tx| {
        vec::upsert(tx, a, "memory", "ka", &[1.0, 0.0, 0.0, 0.0]).unwrap();
        vec::upsert(tx, b, "memory", "kb", &[1.0, 0.0, 0.0, 0.0]).unwrap();
    });

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "one pair, not two: {pairs:?}");
    assert_eq!(pairs[0].distance, 0.0);
}

#[test]
fn an_empty_or_single_row_store_is_quiet() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    assert!(
        dupes::find(&conn, &Reader::everything(), 0.05, 50)
            .unwrap()
            .is_empty()
    );

    let embedder = HashEmbedder::new(4);
    common::add_now(&conn, &embedder, &memory("solo", "Solo", "only")).unwrap();
    assert!(
        dupes::find(&conn, &Reader::everything(), 0.05, 50)
            .unwrap()
            .is_empty()
    );
}

fn pair(
    conn: &rusqlite::Connection,
    embedder: &HashEmbedder,
    key_a: &str,
    body_a: &str,
    key_b: &str,
    body_b: &str,
) {
    let (a, _) = common::add_now(conn, embedder, &memory(key_a, key_a, body_a)).unwrap();
    let (b, _) = common::add_now(conn, embedder, &memory(key_b, key_b, body_b)).unwrap();
    common::in_tx(conn, |tx| {
        vec::upsert(tx, a, "memory", key_a, &[1.0, 0.0, 0.0, 0.0]).unwrap();
        vec::upsert(tx, b, "memory", key_b, &[1.0, 0.0, 0.0, 0.0]).unwrap();
    });
}

#[test]
fn a_dated_series_is_marked_series_and_the_plan_refuses_it() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let body = "offsite backup verified: 606 ids, 0 unreconstructable.";
    pair(
        &conn,
        &embedder,
        "offsite-2026-11-05",
        body,
        "offsite-2026-11-06",
        body,
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0].class, dupes::Class::Series);

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a series is never a merge step: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1);
    assert_eq!(plan.refused[0].class, dupes::Class::Series);
    assert!(plan.refused[0].reason.contains("dated series"), "{plan:?}");
}

#[test]
fn the_same_row_twice_is_a_duplicate_and_the_plan_names_the_keeper() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let body = "the turn boundary is offered once per wake, and a miss is not a failure.";
    pair(
        &conn,
        &embedder,
        "aaa-spine-boundary",
        body,
        "bbb-spine-boundary",
        body,
    );
    // A verbatim duplicate is the one case with no currency signal at all, so the two writes must
    // share an `updated` for the assertion to be about the duplicate class rather than about
    // whether the pair straddled a one-second boundary. When they did, `keeper` preferred the
    // later `updated` and named bbb; the same race `e18a84e` and #322 pinned elsewhere.
    stamp(&conn, "aaa-spine-boundary", "2026-01-01 00:00:00");
    stamp(&conn, "bbb-spine-boundary", "2026-01-01 00:00:00");

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs[0].class, dupes::Class::Duplicate);

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert_eq!(plan.steps.len(), 1, "{plan:?}");
    assert_eq!(plan.steps[0].keep, "aaa-spine-boundary");
    assert_eq!(plan.steps[0].absorb, "bbb-spine-boundary");
    assert!(!plan.steps[0].reason.is_empty(), "a plan must say why");
}

#[test]
fn a_verbatim_capture_with_an_address_is_an_artifact() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let body = "diff --git a/src/x.rs b/src/x.rs\n@@ -1,2 +1,3 @@\n-old\n+new\ncommit 643eeb8";
    pair(
        &conn,
        &embedder,
        "pr192-current-diff",
        body,
        "pr192-head-diff",
        body,
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs[0].class, dupes::Class::Artifact);
    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(
        plan.steps.is_empty(),
        "an artifact needs a cited survivor first: {plan:?}"
    );
}

#[test]
fn a_cluster_of_three_gets_one_keeper_and_executable_steps() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    let body = "the turn boundary is offered once per wake, and a miss is not a failure.";
    for key in ["aaa-cluster", "bbb-cluster", "ccc-cluster"] {
        let (id, _) = common::add_now(&conn, &embedder, &memory(key, key, body)).unwrap();
        common::in_tx(&conn, |tx| {
            vec::upsert(tx, id, "memory", key, &[1.0, 0.0, 0.0, 0.0]).unwrap()
        });
    }

    // Currency rule: pin distinct `updated` values so the keeper is the LATEST row and not an
    // artefact of whether the three rapid inserts straddled a one-second boundary.
    stamp(&conn, "aaa-cluster", "2026-01-01 00:00:00");
    stamp(&conn, "bbb-cluster", "2026-01-01 00:00:01");
    stamp(&conn, "ccc-cluster", "2026-01-01 00:00:02");

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(
        pairs.len(),
        3,
        "three mutually-close rows are three pairs: {pairs:?}"
    );

    let plan = dupes::plan(&conn, &pairs).unwrap();
    let absorbed: Vec<&str> = plan.steps.iter().map(|s| s.absorb.as_str()).collect();
    assert_eq!(absorbed.len(), 2, "a cluster of 3 is N-1 steps: {plan:?}");

    let mut unique = absorbed.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        absorbed.len(),
        "a row is absorbed TWICE: {absorbed:?}"
    );
    let keeper = plan
        .steps
        .first()
        .expect("a cluster of 3 has steps")
        .keep
        .clone();
    assert_eq!(
        keeper, "ccc-cluster",
        "the latest-updated row is the keeper: {plan:?}"
    );
    for step in &plan.steps {
        assert!(
            !absorbed.contains(&step.keep.as_str()),
            "keeper {} is itself absorbed: {plan:?}",
            step.keep
        );
        assert_eq!(step.keep, keeper, "one keeper for the component: {plan:?}");
        assert!(
            step.reason.contains("cluster of 3"),
            "the reason must name the cluster: {plan:?}"
        );
    }

    let mut backwards = pairs.clone();
    backwards.reverse();
    let again = dupes::plan(&conn, &backwards).unwrap();
    assert_eq!(
        serde_json::to_string(&plan).unwrap(),
        serde_json::to_string(&again).unwrap(),
        "the plan must not depend on the order the pairs arrived in"
    );
}

/// The acceptance question is whether ALL the steps can be executed, not whether each step is right.
///
/// Three rows, one connected component: the finder returns `(A,B)` and `(B,C)` and nothing else. A
/// plan built per PAIR absorbs `B` twice (or absorbs the keeper that step 1 just named), which is an
/// instruction no order can follow. So this test does not inspect the plan's shape — it APPLIES the
/// plan to a simulated row set and fails on the first step that cannot be carried out.
#[test]
fn a_three_row_cluster_plan_is_executable() {
    use std::collections::{BTreeSet, HashMap};

    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    // Same content in every row, so every close pair is `duplicate`. The geometry is set by hand:
    // A~B and B~C sit inside the 0.05 ceiling, A~C sits outside it, so the finder's pairs are
    // exactly the two edges of one path — a component of three with no shortcut edge.
    let body = "the turn boundary is offered once per wake, and a miss is not a failure.";
    let rows_in: [(&str, [f32; 4]); 3] = [
        ("aaa-row", [1.0, 0.0, 0.0, 0.0]),
        ("bbb-row", [1.0, 0.2, 0.0, 0.0]),
        ("ccc-row", [1.0, 0.4, 0.0, 0.0]),
    ];
    for (key, vector) in rows_in {
        let (id, _) = common::add_now(&conn, &embedder, &memory(key, key, body)).unwrap();
        common::in_tx(&conn, |tx| vec::upsert(tx, id, "memory", key, &vector)).unwrap();
    }

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    // ★ The pair SHAPE is checked, not assumed: if the finder returns something else (a star, a
    // triangle, one pair, or a refusal class), this test says so instead of quietly adapting.
    let shape: BTreeSet<(String, String)> = pairs
        .iter()
        .map(|p| (p.key_a.clone(), p.key_b.clone()))
        .collect();
    assert_eq!(
        shape,
        BTreeSet::from([
            ("aaa-row".to_string(), "bbb-row".to_string()),
            ("bbb-row".to_string(), "ccc-row".to_string()),
        ]),
        "the finder returned a different pair shape: {pairs:?}"
    );
    assert!(
        pairs.iter().all(|p| p.class == dupes::Class::Duplicate),
        "every close pair here is a duplicate: {pairs:?}"
    );

    let plan = dupes::plan(&conn, &pairs).unwrap();

    // Apply the plan IN THE ORDER PRINTED to a simulated row set, mutating it as a real merge would.
    let mut rows: HashMap<String, String> = rows_in
        .iter()
        .map(|(key, _)| (key.to_string(), body.to_string()))
        .collect();
    let inputs: BTreeSet<String> = rows.keys().cloned().collect();
    let mut absorbed: BTreeSet<String> = BTreeSet::new();
    let mut keeper_of_step_one: Option<String> = None;
    for (i, step) in plan.steps.iter().enumerate() {
        assert!(
            rows.contains_key(&step.absorb),
            "step {i} absorbs `{}`, which does not exist when the step is applied — the plan is \
             not executable in order: {plan:?}",
            step.absorb
        );
        assert!(
            rows.contains_key(&step.keep),
            "step {i} keeps `{}`, which does not exist when the step is applied: {plan:?}",
            step.keep
        );
        assert!(
            absorbed.insert(step.absorb.clone()),
            "`{}` is absorbed more than once: {plan:?}",
            step.absorb
        );
        if i == 0 {
            keeper_of_step_one = Some(step.keep.clone());
        } else if let Some(keeper) = &keeper_of_step_one {
            assert_ne!(
                &step.absorb, keeper,
                "the keeper named in step 1 (`{keeper}`) is absorbed by a later step: {plan:?}"
            );
        }
        rows.remove(&step.absorb);
    }

    assert_eq!(
        rows.len(),
        1,
        "exactly one row must survive the whole plan, found {:?}: {plan:?}",
        rows.keys().collect::<Vec<_>>()
    );
    let survivor = rows.keys().next().expect("one survivor");
    assert_eq!(
        Some(survivor),
        keeper_of_step_one.as_ref(),
        "the surviving row must be the keeper the plan names: {plan:?}"
    );

    let mut covered = absorbed;
    covered.insert(survivor.clone());
    assert_eq!(
        covered, inputs,
        "absorbed ∪ {{keeper}} must be the three input keys exactly — nothing lost, nothing \
         invented: {plan:?}"
    );
}

#[test]
fn a_capture_quoted_by_a_lesson_is_refused_not_merged() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let capture = "```text\nerror: the gate refused\ncommit 643eeb8\n```\n";
    let lesson = format!(
        "{capture}\nThe lesson: read the log before inventing a cause.\n\
         A cache push is not a test.\n\
         A re-run that claims a cause is indistinguishable from a fix.\n"
    );
    pair(
        &conn,
        &embedder,
        "pr192-gate-log",
        capture,
        "a-lesson-about-the-gate",
        &lesson,
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs[0].class, dupes::Class::Artifact);
    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a lesson may quote the receipt; it must not be merged with it: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
}

#[test]
fn close_by_embedding_but_different_in_content_is_distinct() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    pair(
        &conn,
        &embedder,
        "offsite-retention",
        "backups are verified by opening a copy, never by the copy existing.",
        "offsite-schedule",
        "the offsite job runs at 04:30 and reports the id count it verified.",
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs[0].class, dupes::Class::Distinct);
    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(plan.steps.is_empty());
    assert_eq!(plan.refused[0].class, dupes::Class::Distinct);
}
// ── #252 (A): the keeper rule needs a CURRENCY signal, not a popularity one ──────────────────────
//
// Three fixtures, as the issue's comment asked for: a supersession pair (refused, direction named),
// a pair whose two currency signals point at OPPOSITE rows (refused, both signals named), and the
// plain case (planned, the later row is the keeper).

fn plan_pair(key_a: &str, key_b: &str) -> dupes::DupePair {
    dupes::DupePair {
        key_a: key_a.to_string(),
        title_a: key_a.to_string(),
        key_b: key_b.to_string(),
        title_b: key_b.to_string(),
        distance: 0.01,
        class: dupes::Class::Duplicate,
        shared_identifiers: Vec::new(),
        title_jaccard: 0.0,
        same_mechanism: Vec::new(),
    }
}

fn row_id(conn: &rusqlite::Connection, key: &str) -> i64 {
    conn.query_row(
        "SELECT id FROM memory WHERE key = ?1",
        rusqlite::params![key],
        |r| r.get(0),
    )
    .unwrap()
}

fn cite(conn: &rusqlite::Connection, from: &str, to: &str) {
    let id = row_id(conn, from);
    conn.execute(
        "INSERT OR IGNORE INTO memory_link (from_id, to_key, rel, to_type) VALUES (?1, ?2, 'see', 'memory')",
        rusqlite::params![id, to],
    )
    .unwrap();
}

fn stamp(conn: &rusqlite::Connection, key: &str, updated: &str) {
    conn.execute(
        "UPDATE memory SET updated = ?1 WHERE key = ?2",
        rusqlite::params![updated, key],
    )
    .unwrap();
}

#[test]
fn a_revision_pair_is_refused_as_a_supersession_and_the_direction_is_named() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    // The live specimen from #252 §1: a rev-1 verbatim with two citers beside a rev-4 mirror with
    // none. Inbound refs favour the OLD row; that is exactly the signal that must not decide.
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "issue-52-body-verbatim-2026-10-26",
            "issue 52 body",
            "verbatim fetch of soma/spine#52, revision 1",
        ),
    )
    .unwrap();
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "spine-issue-52-turn-boundary",
            "turn boundary",
            "revision 4 of soma/spine#52: the correction is added",
        ),
    )
    .unwrap();
    for citer in ["citer-one", "citer-two"] {
        common::add_now(&conn, &embedder, &memory(citer, citer, "unrelated body")).unwrap();
        cite(&conn, citer, "issue-52-body-verbatim-2026-10-26");
    }
    stamp(
        &conn,
        "issue-52-body-verbatim-2026-10-26",
        "2026-10-26 08:00:00",
    );
    stamp(&conn, "spine-issue-52-turn-boundary", "2026-11-13 08:00:00");

    let pair = plan_pair(
        "issue-52-body-verbatim-2026-10-26",
        "spine-issue-52-turn-boundary",
    );
    let plan = dupes::plan(&conn, std::slice::from_ref(&pair)).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a supersession is never a merge step: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("SUPERSESSION"), "{reason}");
    assert!(
        reason.contains("Delete issue-52-body-verbatim-2026-10-26"),
        "the refusal must name the direction: {reason}"
    );

    // The verdict may not depend on the order the pair arrived in.
    let flipped = plan_pair(
        "spine-issue-52-turn-boundary",
        "issue-52-body-verbatim-2026-10-26",
    );
    let again = dupes::plan(&conn, &[flipped]).unwrap();
    assert_eq!(
        serde_json::to_string(&plan).unwrap(),
        serde_json::to_string(&again).unwrap(),
        "the refusal must not depend on pair order"
    );
}

#[test]
fn a_verbatim_row_that_names_a_later_revision_is_the_keeper() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    common::add_now(
        &conn,
        &embedder,
        &memory(
            "issue-52-verbatim-rev4",
            "issue 52 body",
            "verbatim capture of soma/spine#52, revision 4",
        ),
    )
    .unwrap();
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "issue-52-rev3",
            "issue 52 draft",
            "revision 3 of soma/spine#52: the correction is missing",
        ),
    )
    .unwrap();

    let pair = plan_pair("issue-52-verbatim-rev4", "issue-52-rev3");
    let plan = dupes::plan(&conn, &[pair]).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a supersession is never a merge step: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("SUPERSESSION"), "{reason}");
    assert!(
        reason.contains("Delete issue-52-rev3"),
        "the later revision is the keeper: {reason}"
    );
    assert!(
        !reason.contains("Delete issue-52-verbatim-rev4"),
        "a verbatim capture that names revision 4 is not superseded by revision 3: {reason}"
    );

    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "plain-verbatim",
            "capture",
            "verbatim capture of soma/spine#52, no number",
        ),
    )
    .unwrap();
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "named-rev1",
            "revision 1",
            "revision 1 of soma/spine#52: the drafted correction",
        ),
    )
    .unwrap();

    let plan = dupes::plan(&conn, &[plan_pair("named-rev1", "plain-verbatim")]).unwrap();
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    let reason = &plan.refused[0].reason;
    assert!(
        reason.contains("Delete plain-verbatim"),
        "a bare verbatim still ranks below an explicit revision: {reason}"
    );
}

#[test]
fn when_updated_and_inbound_refs_point_at_opposite_rows_the_plan_refuses_and_names_both() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    // No revision markers: only the two signal columns can speak, and they disagree.
    common::add_now(
        &conn,
        &embedder,
        &memory("aaa-old-but-cited", "a", "the endpoint is /reviews/<id>"),
    )
    .unwrap();
    common::add_now(
        &conn,
        &embedder,
        &memory(
            "bbb-new-but-uncited",
            "b",
            "the endpoint moved to /reviews/<id>/submit",
        ),
    )
    .unwrap();
    for citer in ["citer-one", "citer-two"] {
        common::add_now(&conn, &embedder, &memory(citer, citer, "unrelated body")).unwrap();
        cite(&conn, citer, "aaa-old-but-cited");
    }
    stamp(&conn, "aaa-old-but-cited", "2026-10-25 08:00:00");
    stamp(&conn, "bbb-new-but-uncited", "2026-11-17 08:00:00");

    let pair = plan_pair("aaa-old-but-cited", "bbb-new-but-uncited");
    let plan = dupes::plan(&conn, &[pair]).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a keeper is not guessed when the signals disagree: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("disagree"), "{reason}");
    assert!(
        reason.contains("`updated` favours bbb-new-but-uncited"),
        "{reason}"
    );
    assert!(
        reason.contains("inbound references favour aaa-old-but-cited"),
        "{reason}"
    );
}

#[test]
fn with_no_markers_and_one_clear_updated_winner_the_later_row_is_the_keeper() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);

    common::add_now(
        &conn,
        &embedder,
        &memory("aaa-first-draft", "a", "the same claim, first wording"),
    )
    .unwrap();
    common::add_now(
        &conn,
        &embedder,
        &memory("bbb-second-draft", "b", "the same claim, repaired wording"),
    )
    .unwrap();
    stamp(&conn, "aaa-first-draft", "2026-11-01 08:00:00");
    stamp(&conn, "bbb-second-draft", "2026-11-02 08:00:00");

    let pair = plan_pair("aaa-first-draft", "bbb-second-draft");
    let plan = dupes::plan(&conn, &[pair]).unwrap();
    assert_eq!(plan.steps.len(), 1, "{plan:?}");
    assert_eq!(plan.steps[0].keep, "bbb-second-draft");
    assert_eq!(plan.steps[0].absorb, "aaa-first-draft");
    assert!(plan.steps[0].reason.contains("later `updated`"), "{plan:?}");
}

// ── #302: independent fixtures for the stated keeper order — older `created`, then smaller key ──

#[test]
fn keeper_created_tiebreak_is_older_and_key_tiebreak_is_smaller() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let body = "the turn boundary is offered once per wake, and a miss is not a failure.";
    for key in ["zzz-older", "aaa-newer"] {
        common::add_now(&conn, &embedder, &memory(key, key, body)).unwrap();
    }
    stamp(&conn, "zzz-older", "2026-03-01 00:00:00");
    stamp(&conn, "aaa-newer", "2026-03-01 00:00:00");
    conn.execute(
        "UPDATE memory SET created = '2026-01-01 00:00:00' WHERE key = 'zzz-older'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE memory SET created = '2026-01-02 00:00:00' WHERE key = 'aaa-newer'",
        [],
    )
    .unwrap();

    let plan = dupes::plan(&conn, &[plan_pair("aaa-newer", "zzz-older")]).unwrap();
    assert_eq!(plan.steps.len(), 1, "{plan:?}");
    assert_eq!(
        plan.steps[0].keep, "zzz-older",
        "created prefers the OLDER row, not the lexicographically smaller one"
    );
    assert!(
        plan.steps[0].reason.contains("older (2026-01-01"),
        "{}",
        plan.steps[0].reason
    );

    // Equal created: the last-resort key tiebreak prefers the lexicographically smaller key.
    conn.execute(
        "UPDATE memory SET created = '2026-01-01 00:00:00' WHERE key = 'aaa-newer'",
        [],
    )
    .unwrap();
    let plan = dupes::plan(&conn, &[plan_pair("zzz-older", "aaa-newer")]).unwrap();
    assert_eq!(plan.steps[0].keep, "aaa-newer", "{plan:?}");
    assert!(
        plan.steps[0].reason.contains("lexicographically smaller"),
        "{}",
        plan.steps[0].reason
    );
}

fn pair_titled(
    conn: &rusqlite::Connection,
    embedder: &HashEmbedder,
    a: (&str, &str, &str),
    b: (&str, &str, &str),
) {
    let (key_a, title_a, body_a) = a;
    let (key_b, title_b, body_b) = b;
    let (a, _) = common::add_now(conn, embedder, &memory(key_a, title_a, body_a)).unwrap();
    let (b, _) = common::add_now(conn, embedder, &memory(key_b, title_b, body_b)).unwrap();
    common::in_tx(conn, |tx| {
        vec::upsert(tx, a, "memory", key_a, &[1.0, 0.0, 0.0, 0.0]).unwrap();
        vec::upsert(tx, b, "memory", key_b, &[1.0, 0.0, 0.0, 0.0]).unwrap();
    });
}

#[test]
fn shared_identifiers_with_no_shared_lines_make_a_paraphrase_and_the_plan_refuses_it() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let body_a = "The repair calls POST /pulls/{n}/reviews/{id} and hit a 422.\nUse memory_dupes --plan after checking src/store/dupes.rs.";
    let body_b = "Measured on a separate probe: POST /pulls/{n}/reviews/{id} accepted the shape.\nThe --plan flag plus src/store/dupes.rs decide the audit.";
    pair_titled(
        &conn,
        &embedder,
        ("review-route-repair", "review-route-repair", body_a),
        ("endpoint-measurement", "endpoint-measurement", body_b),
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let pair = &pairs[0];
    assert_eq!(pair.class, dupes::Class::Paraphrase, "{pair:?}");
    assert_eq!(
        pair.shared_identifiers,
        vec![
            "--plan".to_string(),
            "POST /pulls/{n}/reviews/{id}".to_string(),
            "src/store/dupes.rs".to_string()
        ],
        "{pair:?}"
    );
    assert!(pair.title_jaccard < 0.5, "{pair:?}");
    assert!(!pair.same_mechanism.is_empty(), "{pair:?}");
    assert!(
        pair.same_mechanism[0].contains("shared identifiers"),
        "{pair:?}"
    );

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(plan.steps.is_empty(), "{plan:?}");
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    assert_eq!(plan.refused[0].class, dupes::Class::Paraphrase);
    assert!(plan.refused[0].reason.contains("paraphrase"), "{plan:?}");
}

#[test]
fn title_token_jaccard_at_or_above_half_makes_a_paraphrase() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    let title_a = "forgejo-review-event-is-approved-not-approve";
    let title_b = "forgejo-review-event-must-be-approved-not-approve";
    pair_titled(
        &conn,
        &embedder,
        (
            "review-event-a",
            title_a,
            "First note explains the review flow differently.",
        ),
        (
            "review-event-b",
            title_b,
            "Second record restates the pending draft behavior in other words.",
        ),
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let pair = &pairs[0];
    assert_eq!(pair.class, dupes::Class::Paraphrase, "{pair:?}");
    assert!(
        pair.shared_identifiers.len() < 2,
        "the title signal alone raised this pair: {pair:?}"
    );
    assert!((pair.title_jaccard - 0.6667).abs() < 0.001, "{pair:?}");
    assert!(
        pair.same_mechanism
            .iter()
            .any(|r| r.contains("title token Jaccard")),
        "{pair:?}"
    );
}

#[test]
fn one_shared_identifier_and_low_title_overlap_stays_distinct() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    pair_titled(
        &conn,
        &embedder,
        (
            "offsite-retention",
            "offsite-retention",
            "backups are verified by opening a copy in src/backup.rs, never by the copy existing.",
        ),
        (
            "offsite-schedule",
            "offsite-schedule",
            "the offsite job runs at 04:30 and writes src/backup.rs with the id count it verified.",
        ),
    );

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let pair = &pairs[0];
    assert_eq!(pair.class, dupes::Class::Distinct, "{pair:?}");
    assert_eq!(pair.shared_identifiers, vec!["src/backup.rs".to_string()]);
    assert!(pair.title_jaccard < 0.5, "{pair:?}");
    assert!(pair.same_mechanism.is_empty(), "{pair:?}");

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(plan.steps.is_empty());
    assert_eq!(plan.refused[0].class, dupes::Class::Distinct);
}

// ── #252 (B): the contradiction class needs an explicit signal, not distance ───────────────────

#[test]
fn incompatible_claims_on_one_identifier_are_a_contradiction_not_distinct() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    pair_titled(
        &conn,
        &embedder,
        (
            "review-route-old",
            "review route old",
            "POST /pulls/{n}/reviews/{id} returns 200 on a fresh POST.\nThe approval lands on the first attempt.",
        ),
        (
            "review-route-new",
            "review route new",
            "POST /pulls/{n}/reviews/{id} returns 405 on a fresh POST.\nThe same call now refuses at the route.",
        ),
    );
    stamp(&conn, "review-route-old", "2026-10-25 08:00:00");
    stamp(&conn, "review-route-new", "2026-11-17 08:00:00");

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    let pair = &pairs[0];
    assert_eq!(pair.class, dupes::Class::Contradiction, "{pair:?}");
    assert_eq!(pair.class.as_str(), "contradiction");
    assert!(
        pair.same_mechanism
            .iter()
            .any(|m| m.contains("contradiction on `status`")
                && m.contains("200")
                && m.contains("405")),
        "{pair:?}"
    );

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a contradiction is never a merge step: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    assert_eq!(plan.refused[0].class, dupes::Class::Contradiction);
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("CONTRADICTION"), "{reason}");
    assert!(reason.contains("`status`"), "{reason}");
    assert!(reason.contains("200") && reason.contains("405"), "{reason}");
    assert!(
        reason.contains("verify the newer measurement"),
        "must not delete the older row before re-running the newer measurement: {reason}"
    );
    assert!(
        reason.contains("delete the older row (review-route-old)"),
        "{reason}"
    );
    assert!(
        !reason.contains("false positive") && !reason.contains("distinct"),
        "a contradiction must not read as benign: {reason}"
    );
}

#[test]
fn a_named_field_disagreement_is_named_even_when_both_rows_share_a_date() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    pair_titled(
        &conn,
        &embedder,
        (
            "review-event-a",
            "review event a",
            "POST /pulls/{n}/reviews/{id} with {event: APPROVED} works.",
        ),
        (
            "review-event-b",
            "review event b",
            "POST /pulls/{n}/reviews/{id} with {event: APPROVE} is refused.",
        ),
    );
    stamp(&conn, "review-event-a", "2026-11-17 08:00:00");
    stamp(&conn, "review-event-b", "2026-11-17 08:00:00");

    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0].class, dupes::Class::Contradiction, "{pairs:?}");

    let plan = dupes::plan(&conn, &pairs).unwrap();
    assert!(plan.steps.is_empty(), "{plan:?}");
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("`event`"), "{reason}");
    assert!(
        reason.contains("approved") && reason.contains("approve"),
        "{reason}"
    );
    assert!(reason.contains("both dated 2026-11-17"), "{reason}");
    assert!(reason.contains("Re-run BOTH measurements"), "{reason}");
    assert!(!reason.contains("later row"), "{reason}");
}

#[test]
fn a_later_date_without_an_incompatible_claim_is_not_a_contradiction() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    pair_titled(
        &conn,
        &embedder,
        (
            "same-claim-old",
            "same claim old",
            "POST /pulls/{n}/reviews/{id} returns 200 on a fresh POST.",
        ),
        (
            "same-claim-new",
            "same claim new",
            "POST /pulls/{n}/reviews/{id} returns 200 on a fresh POST.",
        ),
    );
    stamp(&conn, "same-claim-old", "2026-10-25 08:00:00");
    stamp(&conn, "same-claim-new", "2026-11-17 08:00:00");
    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_ne!(
        pairs[0].class,
        dupes::Class::Contradiction,
        "one dated later is not a contradiction when the claims agree: {pairs:?}"
    );

    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    pair_titled(
        &conn,
        &embedder,
        (
            "route-a",
            "route a",
            "POST /pulls/{n}/reviews returns 200 on a fresh POST.",
        ),
        (
            "route-b",
            "route b",
            "POST /pulls/{n}/reviews/{id}/submit returns 405 on a fresh POST.",
        ),
    );
    stamp(&conn, "route-a", "2026-10-25 08:00:00");
    stamp(&conn, "route-b", "2026-11-17 08:00:00");
    let pairs = dupes::find(&conn, &Reader::everything(), 0.05, 50).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_ne!(
        pairs[0].class,
        dupes::Class::Contradiction,
        "no shared identifier is not a contradiction: {pairs:?}"
    );
}

// ── §3: a plan never proposes a merge the caller cannot write ──────────────────────────────────

fn seed_pens(conn: &rusqlite::Connection) {
    for (name, parent) in [
        ("estate", None),
        ("james", Some("estate")),
        ("stet", Some("james")),
        ("cline", Some("james")),
    ] {
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind, parent_id)
             VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
            rusqlite::params![name, parent],
        )
        .unwrap();
    }
}

fn add_owned_duplicate(
    conn: &rusqlite::Connection,
    embedder: &HashEmbedder,
    key: &str,
    owner: &str,
    updated: &str,
) {
    let mem = Memory {
        key: ellmephant::names::Key::new(key).unwrap(),
        title: key.to_string(),
        body: "the turn boundary is offered once per wake, and a miss is not a failure."
            .to_string(),
        asserted_by: Some(ellmephant::names::Pen::new(owner).unwrap()),
        ..Default::default()
    };
    let (id, _) = common::add_now(conn, embedder, &mem).unwrap();
    common::in_tx(conn, |tx| {
        vec::upsert(tx, id, "memory", key, &[1.0, 0.0, 0.0, 0.0]).unwrap();
    });
    stamp(conn, key, updated);
}

#[test]
fn a_plan_refuses_a_merge_the_caller_cannot_write_and_the_owner_can_still_plan() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    seed_pens(&conn);
    add_owned_duplicate(&conn, &embedder, "aaa-dup", "stet", "2026-01-01 00:00:00");
    add_owned_duplicate(&conn, &embedder, "bbb-dup", "stet", "2026-01-02 00:00:00");

    let cline = Reader::pen(&ellmephant::names::Pen::new("cline").unwrap())
        .in_tree(&conn)
        .with_borrowed(&conn);
    let plan = dupes::plan_for(&conn, &cline, 0.05, 50).unwrap();
    assert!(
        plan.steps.is_empty(),
        "a sibling cannot write either row, so no merge is proposed: {plan:?}"
    );
    assert_eq!(plan.refused.len(), 1, "{plan:?}");
    assert_eq!(plan.refused[0].class, dupes::Class::Duplicate);
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("cannot write both rows"), "{reason}");
    assert!(
        reason.contains("aaa-dup") && reason.contains("bbb-dup"),
        "{reason}"
    );

    let stet = Reader::pen(&ellmephant::names::Pen::new("stet").unwrap())
        .in_tree(&conn)
        .with_borrowed(&conn);
    let plan = dupes::plan_for(&conn, &stet, 0.05, 50).unwrap();
    assert_eq!(
        plan.steps.len(),
        1,
        "the owner may write both rows: {plan:?}"
    );
    assert_eq!(plan.steps[0].keep, "bbb-dup");
    assert_eq!(plan.steps[0].absorb, "aaa-dup");
    assert!(plan.refused.is_empty(), "{plan:?}");
}

#[test]
fn authority_is_checked_for_both_the_keeper_and_the_absorbed_row() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(4);
    seed_pens(&conn);
    add_owned_duplicate(&conn, &embedder, "aaa-mine", "cline", "2026-01-01 00:00:00");
    add_owned_duplicate(
        &conn,
        &embedder,
        "bbb-theirs",
        "stet",
        "2026-01-02 00:00:00",
    );
    let cline = Reader::pen(&ellmephant::names::Pen::new("cline").unwrap())
        .in_tree(&conn)
        .with_borrowed(&conn);
    let plan = dupes::plan_for(&conn, &cline, 0.05, 50).unwrap();
    assert!(
        plan.steps.is_empty(),
        "the keeper is writable but the absorbed row is not: {plan:?}"
    );
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("bbb-theirs"), "{reason}");
    assert!(reason.contains("stet"), "{reason}");

    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed_pens(&conn);
    add_owned_duplicate(&conn, &embedder, "aaa-mine", "cline", "2026-01-02 00:00:00");
    add_owned_duplicate(
        &conn,
        &embedder,
        "bbb-theirs",
        "stet",
        "2026-01-01 00:00:00",
    );
    let cline = Reader::pen(&ellmephant::names::Pen::new("cline").unwrap())
        .in_tree(&conn)
        .with_borrowed(&conn);
    let plan = dupes::plan_for(&conn, &cline, 0.05, 50).unwrap();
    assert!(
        plan.steps.is_empty(),
        "the absorbed row is writable but the keeper is not: {plan:?}"
    );
    let reason = &plan.refused[0].reason;
    assert!(reason.contains("bbb-theirs"), "{reason}");
}
