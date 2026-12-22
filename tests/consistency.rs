mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::names::{Key, Pen};
use ellmephant::search::{self, MatchMode, Query};
use ellmephant::store::audience::Reader;
use ellmephant::store::consistency::{self, StateVsRecord};
use ellmephant::store::links::{self, Kind, Rel};
use ellmephant::store::project;
use ellmephant::store::{self, Memory, Patch};

fn open() -> (tempfile::TempDir, rusqlite::Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    conn.execute_batch(
        "INSERT INTO pen (name, kind) VALUES ('cline', 'self');
         INSERT INTO pen (name, kind, parent_id)
         VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'cline'));",
    )
    .expect("pens");
    (dir, conn)
}

fn add(conn: &rusqlite::Connection, key: &str, body: &str) -> Key {
    let key = Key::new(key).expect("key");
    store::add(
        conn,
        &Memory {
            key: key.clone(),
            title: key.to_string(),
            body: body.to_string(),
            asserted_by: Some(Pen::new("james").unwrap()),
            ..Default::default()
        },
    )
    .expect("add");
    key
}

#[test]
fn due_query_includes_past_recheck_and_excludes_future() {
    let (_dir, conn) = open();
    let past = Key::new("past-note").unwrap();
    let future = Key::new("future-note").unwrap();
    store::add(
        &conn,
        &Memory {
            key: past.clone(),
            title: "past".into(),
            body: "old claim".into(),
            recheck_by: Some("2020-01-01".into()),
            ..Default::default()
        },
    )
    .unwrap();
    store::add(
        &conn,
        &Memory {
            key: future.clone(),
            title: "future".into(),
            body: "fresh claim".into(),
            recheck_by: Some("2999-01-01".into()),
            ..Default::default()
        },
    )
    .unwrap();
    project::upsert(
        &conn,
        &project::Project {
            key: "past-project".into(),
            title: "Past".into(),
            recheck_by: Some("2020-01-01".into()),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    project::upsert(
        &conn,
        &project::Project {
            key: "future-project".into(),
            title: "Future".into(),
            recheck_by: Some("2999-01-01".into()),
            ..Default::default()
        },
        None,
    )
    .unwrap();

    let due = consistency::due(&conn, &Reader::everything()).unwrap();
    let keys: Vec<(&str, &str)> = due.iter().map(|d| (d.kind, d.key.as_str())).collect();
    assert!(keys.contains(&("memory", "past-note")), "{keys:?}");
    assert!(keys.contains(&("project", "past-project")), "{keys:?}");
    assert!(!keys.iter().any(|(_, k)| *k == "future-note"), "{keys:?}");
    assert!(
        !keys.iter().any(|(_, k)| *k == "future-project"),
        "{keys:?}"
    );
    assert!(due.iter().all(|d| d.signal == "recheck_due"));

    let past_mem = store::get(&conn, "past-note").unwrap().unwrap();
    let future_mem = store::get(&conn, "future-note").unwrap().unwrap();
    assert!(past_mem.recheck_due);
    assert!(!future_mem.recheck_due);
}

#[test]
fn confirming_a_recheck_writes_a_dated_version_note() {
    let (_dir, conn) = open();
    let key = add(&conn, "checked", "a claim");
    let today: String = conn
        .query_row("SELECT date('now')", [], |r| r.get(0))
        .unwrap();

    let out = consistency::recheck(
        &conn,
        &key,
        &Pen::new("cline").unwrap(),
        None,
        Some("2999-01-01"),
    )
    .expect("recheck");
    assert_eq!(out.version, 1);
    assert!(
        out.note.contains(&today),
        "note names the date: {}",
        out.note
    );
    assert!(out.note.contains("rechecked"), "{}", out.note);
    assert_eq!(out.recheck_by.as_deref(), Some("2999-01-01"));

    let versions = store::version::history(&conn, "checked").unwrap();
    assert_eq!(versions.len(), 1);
    let note = versions[0].note.as_deref().unwrap_or_default();
    assert!(note.contains(&today), "{note}");
    let past = store::version::read(&conn, "checked", 1).unwrap().unwrap();
    assert_eq!(past["body"], "a claim");
    assert_eq!(past["last_written_by"], "james");
    let live = store::get(&conn, "checked").unwrap().unwrap();
    assert_eq!(live.body, "a claim");
    assert_eq!(live.recheck_by.as_deref(), Some("2999-01-01"));
    assert_eq!(
        live.edited_by.as_ref().map(ToString::to_string).as_deref(),
        Some("cline")
    );

    let nonexistent = Key::new("missing").unwrap();
    assert!(
        consistency::recheck(&conn, &nonexistent, &Pen::new("cline").unwrap(), None, None).is_err()
    );
}

#[test]
fn supersedes_is_one_edge_and_search_marks_the_target() {
    let (_dir, conn) = open();
    let a = Key::new("new-claim").unwrap();
    let b = Key::new("old-claim").unwrap();
    add(&conn, a.as_str(), "the corrected claim");
    add(&conn, b.as_str(), "the stale claim");

    let edge = consistency::assert_edge(
        &conn,
        &a,
        b.as_str(),
        Rel::Supersedes,
        &Pen::new("james").unwrap(),
    )
    .expect("assert edge");
    assert_eq!(edge.from, "new-claim");
    assert_eq!(edge.to, "old-claim");
    assert_eq!(edge.asserted_by, "james");
    assert!(edge.asserted_at.is_some());
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_link WHERE rel = 'supersedes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "one edge, not a duplicate");

    let q = Query {
        pattern: Some("stale claim".into()),
        mode: MatchMode::Literal,
        k: 10,
        ..Query::default()
    };
    let bundle = search::run(&conn, None, &Reader::everything(), &q).unwrap();
    let hit = bundle
        .hits
        .iter()
        .find(|h| h.key == "old-claim")
        .expect("stale row still returned, not hidden");
    assert_eq!(hit.superseded_by.as_deref(), Some("new-claim"));

    let wire = ellmephant::wire::search::to_wire_json(
        &bundle,
        &ellmephant::wire::search::Fields::key_only(),
    )
    .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let cols: Vec<&str> = doc["cols"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let ix = cols
        .iter()
        .position(|c| *c == "superseded_by")
        .expect("search marks the row with superseded_by by default");
    let row = doc["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[0] == "old-claim")
        .expect("target row");
    assert_eq!(row[ix], "new-claim");
}

#[test]
fn opposite_supersessions_both_appear_and_the_queue_returns_the_pair_once() {
    let (_dir, conn) = open();
    let a = Key::new("alpha").unwrap();
    let b = Key::new("beta").unwrap();
    add(&conn, a.as_str(), "alpha claim");
    add(&conn, b.as_str(), "beta claim");

    consistency::assert_edge(
        &conn,
        &a,
        b.as_str(),
        Rel::Supersedes,
        &Pen::new("james").unwrap(),
    )
    .unwrap();
    consistency::assert_edge(
        &conn,
        &b,
        a.as_str(),
        Rel::Supersedes,
        &Pen::new("cline").unwrap(),
    )
    .unwrap();

    let queue = consistency::queue(&conn, &Reader::everything()).unwrap();
    assert_eq!(queue.pairs.len(), 1, "both directions are one pair");
    let pair = &queue.pairs[0];
    assert_eq!(pair.pair, ["alpha".to_string(), "beta".to_string()]);
    assert_eq!(pair.edges.len(), 2, "both directions survive");
    assert_eq!(pair.signals, vec!["supersedes"]);
    let authors: Vec<(&str, &str)> = pair
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.asserted_by.as_str()))
        .collect();
    assert!(authors.contains(&("alpha", "james")), "{authors:?}");
    assert!(authors.contains(&("beta", "cline")), "{authors:?}");

    let value = serde_json::to_value(&queue).unwrap();
    assert!(
        value.get("score").is_none(),
        "no blended score on the queue: {value}"
    );
    for pair in value["pairs"].as_array().unwrap() {
        assert!(pair.get("score").is_none(), "no score on a pair: {pair}");
        assert!(
            pair["edges"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e.get("score").is_none()),
            "no score on an edge: {pair}"
        );
    }

    let edges = consistency::list_edges(&conn, &Reader::everything(), Some("alpha"), None).unwrap();
    assert_eq!(edges.len(), 2, "both opposite edges touch alpha");
}

#[test]
fn deleting_a_superseded_key_snapshots_it_and_leaves_a_typed_dangling_edge() {
    let (_dir, conn) = open();
    let a = Key::new("keeper").unwrap();
    let b = Key::new("doomed").unwrap();
    add(&conn, a.as_str(), "the current claim");
    add(&conn, b.as_str(), "the old claim");
    consistency::assert_edge(
        &conn,
        &a,
        b.as_str(),
        Rel::Supersedes,
        &Pen::new("james").unwrap(),
    )
    .unwrap();

    assert!(
        store::delete(&conn, &b, Some(&Pen::new("james").unwrap())).unwrap(),
        "deleted"
    );
    let history = store::version::history(&conn, "doomed").unwrap();
    assert_eq!(history.len(), 1, "the delete snapshotted the row");
    assert_eq!(
        store::version::read(&conn, "doomed", 1).unwrap().unwrap()["body"],
        "the old claim"
    );

    let dangling = links::dangling_edges(&conn, &Reader::everything()).unwrap();
    let edge = dangling
        .iter()
        .find(|e| e.from_key == "keeper" && e.to_key == "doomed")
        .expect("surviving edge is dangling");
    assert_eq!(edge.rel, Rel::Supersedes);
    assert_eq!(edge.to_type, Kind::Memory);

    let wire = ellmephant::wire::links::dangling_to_wire_json(&links::Audit {
        scope_info: ellmephant::store::audience::ReportScope::with_rows(&Reader::everything(), 0),
        dangling,
        withheld: None,
    })
    .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let cols: Vec<&str> = doc["cols"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let rel = cols.iter().position(|c| *c == "rel").expect("kind column");
    let row = doc["dangling"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[0] == "keeper" && r[1] == "doomed")
        .expect("dangling row");
    assert_eq!(row[rel], "supersedes");
}

#[test]
fn repair_respects_protected_lease_and_keeps_the_writer_named() {
    let (_dir, conn) = open();
    let key = Key::new("vault").unwrap();
    store::add(
        &conn,
        &Memory {
            key: key.clone(),
            title: "vault".into(),
            body: "protected claim".into(),
            tags: vec![store::PROTECTED.to_string()],
            asserted_by: Some(Pen::new("james").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let other = Key::new("other").unwrap();
    add(&conn, other.as_str(), "other claim");

    let cline = Pen::new("cline").unwrap();
    let err = consistency::recheck(&conn, &key, &cline, None, None)
        .expect_err("protected row refuses an unleased recheck");
    assert!(err.to_string().contains("PROTECTED"), "{err}");
    let err = consistency::assert_edge(&conn, &key, other.as_str(), Rel::Contradicts, &cline)
        .expect_err("protected row refuses an unleased edge");
    assert!(err.to_string().contains("PROTECTED"), "{err}");

    store::claim::acquire(&conn, "vault", &cline, None).unwrap();
    let out = consistency::recheck(&conn, &key, &cline, Some("still true after lease"), None)
        .expect("leased recheck");
    assert!(out.note.contains("rechecked"));
    assert_eq!(out.last_written_by, "cline");
    let edge = consistency::assert_edge(&conn, &key, other.as_str(), Rel::Contradicts, &cline)
        .expect("leased edge");
    assert_eq!(edge.asserted_by, "cline");
    store::claim::release(&conn, "vault", &cline).unwrap();

    let view: StateVsRecord =
        consistency::state_vs_record(&conn, &Reader::everything(), &key, 5).unwrap();
    assert_eq!(view.current.last_written_by.as_deref(), Some("cline"));
    assert_eq!(view.versions.len(), 1);
    assert_eq!(view.versions[0].last_written_by.as_deref(), Some("james"));
    let note = view.versions[0].note.as_deref().unwrap_or_default();
    assert!(note.contains("rechecked"), "{note}");
    assert!(
        view.versions[0]
            .diff
            .iter()
            .any(|line| line.op == " " && line.text == "protected claim"),
        "diff presents current text beside the record: {:?}",
        view.versions[0].diff
    );
}

#[test]
fn recheck_by_is_carried_by_upsert_and_validated() {
    let (_dir, conn) = open();
    add(&conn, "patch-me", "a claim");
    let patch = Patch {
        key: Some(Key::new("patch-me").unwrap()),
        recheck_by: Some("2030-01-02".into()),
        acted_by: Some(Pen::new("cline").unwrap()),
        ..Default::default()
    };
    store::merge(&conn, &patch).expect("patch sets recheck_by");
    assert_eq!(
        store::get(&conn, "patch-me")
            .unwrap()
            .unwrap()
            .recheck_by
            .as_deref(),
        Some("2030-01-02")
    );
    let bad = Patch {
        key: Some(Key::new("patch-me").unwrap()),
        recheck_by: Some("next tuesday".into()),
        ..Default::default()
    };
    assert!(store::merge(&conn, &bad).is_err(), "bad date is refused");
    let cleared = Patch {
        key: Some(Key::new("patch-me").unwrap()),
        recheck_by: Some(String::new()),
        acted_by: Some(Pen::new("cline").unwrap()),
        ..Default::default()
    };
    store::merge(&conn, &cleared).expect("empty clears");
    assert_eq!(
        store::get(&conn, "patch-me").unwrap().unwrap().recheck_by,
        None
    );
}
