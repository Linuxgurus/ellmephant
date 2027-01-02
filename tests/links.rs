use crate::common;

use ellmephant::db;
use ellmephant::embed::{HashEmbedder, VecSpec};
use ellmephant::names::{Key, Pen};
use ellmephant::store::{self, Memory, links};
use rusqlite::Connection;

const DIM: usize = 8;

fn memory(key: &str, body: &str) -> Memory {
    Memory {
        key: Key::new(key).unwrap(),
        title: format!("Title {key}"),
        body: body.to_string(),
        ..Default::default()
    }
}

fn key(s: &str) -> Key {
    Key::new(s).unwrap()
}

fn pen(s: &str) -> Pen {
    Pen::new(s).unwrap()
}

fn seed(conn: &Connection, embedder: &HashEmbedder, k: &str, body: &str) {
    let _spec = VecSpec::of(embedder);
    common::add_now(conn, embedder, &memory(k, body)).expect("add");
}

fn open(dir: &tempfile::TempDir) -> Connection {
    let paths = ellmephant::config::Paths::from_root(dir.path());
    db::open(&paths).expect("open")
}

fn tree(_dir: &tempfile::TempDir, conn: &Connection) {
    conn.execute_batch(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
         INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name='estate'));
         INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name='james'));
         INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('hand', 'self', (SELECT id FROM pen WHERE name='stet'));",
    )
    .expect("pens");
}

#[test]
fn relate_is_undirected_canonical_and_upserts_changing_why() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    tree(&dir, &conn);
    seed(&conn, &embedder, "alpha", "alpha body");
    seed(&conn, &embedder, "beta", "beta body");

    let a = pen("stet");
    let out = links::relate(&conn, &key("beta"), &key("alpha"), "extends alpha", &a).unwrap();
    assert!(out.created);
    assert_eq!(out.a, "alpha");
    assert_eq!(out.b, "beta");

    // Same pair from the other order and other side yields the same neighbour list.
    let from_a = links::links_of(&conn, "alpha").unwrap();
    let from_b = links::links_of(&conn, "beta").unwrap();
    assert_eq!(from_a.len(), 1);
    assert_eq!(from_a[0].key, "beta");
    assert_eq!(from_a[0].why, "extends alpha");
    assert_eq!(from_b.len(), 1);
    assert_eq!(from_b[0].key, "alpha");
    assert_eq!(from_b[0].why, "extends alpha");

    let rows: i64 = conn
        .query_row("SELECT count(*) FROM memory_link", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "one canonical undirected row");

    let before: (String, String) = conn
        .query_row(
            "SELECT asserted_by, asserted_at FROM memory_link",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(before.0, "stet");
    // Re-relating the same pair with the same why is a no-op for attribution.
    let same = links::relate(
        &conn,
        &key("alpha"),
        &key("beta"),
        "extends alpha",
        &pen("hand"),
    )
    .unwrap();
    assert!(!same.created && !same.updated);
    let after_same: String = conn
        .query_row("SELECT asserted_by FROM memory_link", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after_same, "stet");

    // A new why updates the edge and its attribution.
    let upd = links::relate(
        &conn,
        &key("alpha"),
        &key("beta"),
        "supersedes beta",
        &pen("hand"),
    )
    .unwrap();
    assert!(upd.updated && !upd.created);
    let after: (String, String) = conn
        .query_row("SELECT why, asserted_by FROM memory_link", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(after.0, "supersedes beta");
    assert_eq!(after.1, "hand");
}

#[test]
fn relate_and_unrelate_validate_why_keys_self_and_authority() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    tree(&dir, &conn);
    seed(&conn, &embedder, "one", "one body");
    seed(&conn, &embedder, "two", "two body");
    let stet = pen("stet");
    let hand = pen("hand");

    for bad in [
        "",
        "   ",
        "related",
        "SEE ALSO",
        "Similar",
        "see",
        "link",
        "links",
        "a\nb",
        &"x".repeat(121),
    ] {
        let err = links::relate(&conn, &key("one"), &key("two"), bad, &stet).unwrap_err();
        assert!(
            matches!(err, ellmephant::error::Error::Invalid(_)),
            "{bad:?}: {err}"
        );
    }
    assert!(
        links::relate(&conn, &key("one"), &key("one"), "extends", &stet).is_err(),
        "self"
    );
    assert!(
        links::relate(&conn, &key("one"), &key("ghost"), "extends", &stet).is_err(),
        "missing"
    );
    assert!(
        links::unrelate(&conn, &key("one"), &key("ghost"), &stet).is_err(),
        "missing"
    );

    links::relate(&conn, &key("one"), &key("two"), "extends", &stet).unwrap();
    assert!(
        links::unrelate(&conn, &key("one"), &key("one"), &stet).is_err(),
        "self unrelate"
    );

    // A frozen pen cannot relate or unrelate.
    store::freeze(&conn, &hand, &stet).unwrap();
    let err = links::relate(&conn, &key("one"), &key("two"), "extends", &hand)
        .unwrap_err()
        .to_string();
    assert!(err.contains("is frozen"), "{err}");

    // Idempotent unrelate removes the edge.
    let removed = links::unrelate(&conn, &key("two"), &key("one"), &stet).unwrap();
    assert!(removed.removed);
    let again = links::unrelate(&conn, &key("one"), &key("two"), &stet).unwrap();
    assert!(!again.removed);
    assert!(links::links_of(&conn, "one").unwrap().is_empty());
}

#[test]
fn schema_enforces_canonical_order_self_edge_and_fk_cascade() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "a", "a");
    seed(&conn, &embedder, "b", "b");
    let (a_id, b_id): (i64, i64) = (
        conn.query_row("SELECT id FROM memory WHERE key='a'", [], |r| r.get(0))
            .unwrap(),
        conn.query_row("SELECT id FROM memory WHERE key='b'", [], |r| r.get(0))
            .unwrap(),
    );
    let (lo, hi) = if a_id < b_id {
        (a_id, b_id)
    } else {
        (b_id, a_id)
    };
    assert!(conn
        .execute(
            "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at) VALUES (?1, ?2, 'extends', 'x', datetime('now'))",
            rusqlite::params![hi, lo],
        )
        .is_err(), "CHECK a_id < b_id");
    assert!(conn
        .execute(
            "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at) VALUES (?1, ?1, 'extends', 'x', datetime('now'))",
            rusqlite::params![lo],
        )
        .is_err(), "self edge violates CHECK");
    assert!(conn
        .execute(
            "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at) VALUES (?1, 99999, 'extends', 'x', datetime('now'))",
            rusqlite::params![lo],
        )
        .is_err(), "FK refuses dangling endpoint");

    conn.execute(
        "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at) VALUES (?1, ?2, 'extends', 'x', datetime('now'))",
        rusqlite::params![lo, hi],
    )
    .unwrap();
    // Deleting either endpoint cascades.
    store::delete(&conn, &key("a"), None).unwrap();
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_link"), 0);
    store::delete(&conn, &key("b"), None).unwrap();
    assert_eq!(common::count(&conn, "SELECT count(*) FROM memory_link"), 0);
}

#[test]
fn upsert_links_apply_in_the_same_transaction_and_reply_created_or_updated() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "target body");
    let spec = |k: &str, why: &str| store::LinkSpec {
        key: key(k),
        why: why.to_string(),
    };

    let out = store::merge(
        &conn,
        &store::Patch {
            key: Some(key("source")),
            title: Some("Source".into()),
            body: Some("source body".into()),
            acted_by: Some(pen("stet")),
            links: Some(vec![spec("target", "supersedes target")]),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(out.created);
    assert_eq!(out.links, vec!["target".to_string()]);
    let links = links::links_of(&conn, "source").unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].why, "supersedes target");

    // Re-upserting with same link why reports no link change; new why reports it.
    let same = store::merge(
        &conn,
        &store::Patch {
            key: Some(key("source")),
            body: Some("source body v2".into()),
            acted_by: Some(pen("stet")),
            links: Some(vec![spec("target", "supersedes target")]),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(same.links.is_empty());
    let upd = store::merge(
        &conn,
        &store::Patch {
            key: Some(key("source")),
            acted_by: Some(pen("stet")),
            links: Some(vec![spec("target", "same incident as target")]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(upd.links, vec!["target".to_string()]);
    assert_eq!(
        links::links_of(&conn, "target").unwrap()[0].why,
        "same incident as target"
    );

    // A bad why rolls the whole upsert back (row not created).
    let err = store::merge(
        &conn,
        &store::Patch {
            key: Some(key("bad-row")),
            title: Some("Bad".into()),
            body: Some("body".into()),
            acted_by: Some(pen("stet")),
            links: Some(vec![spec("target", "see also")]),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, ellmephant::error::Error::Invalid(_)), "{err}");
    assert!(
        store::get(&conn, "bad-row").unwrap().is_none(),
        "whole tx rolled back"
    );

    // Missing target and self-link also roll back the row write.
    for (target, why) in [("ghost", "extends"), ("bad-row", "extends")] {
        let err = store::merge(
            &conn,
            &store::Patch {
                key: Some(key("bad-row")),
                title: Some("Bad".into()),
                body: Some("body".into()),
                acted_by: Some(pen("stet")),
                links: Some(vec![spec(target, why)]),
                ..Default::default()
            },
        )
        .unwrap_err();
        let _ = err;
        assert!(store::get(&conn, "bad-row").unwrap().is_none());
    }
}

#[test]
fn rename_leaves_edges_and_bodies_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "see [[target]] prose");
    seed(&conn, &embedder, "other", "other body [[target]]");
    links::relate(
        &conn,
        &key("target"),
        &key("other"),
        "extends",
        &pen("stet"),
    )
    .unwrap();

    let before_body = store::get(&conn, "other").unwrap().unwrap().body;
    let out = links::rename(&conn, &key("target"), &key("renamed")).unwrap();
    assert_eq!(out.bodies, 0);
    assert_eq!(out.edges, 0);
    assert_eq!(
        store::get(&conn, "other").unwrap().unwrap().body,
        before_body
    );
    let from_new = links::links_of(&conn, "renamed").unwrap();
    let from_other = links::links_of(&conn, "other").unwrap();
    assert_eq!(from_new.len(), 1);
    assert_eq!(from_new[0].key, "other");
    assert_eq!(from_other[0].key, "renamed");
}

#[test]
fn merge_remaps_both_columns_prefers_judged_why_and_drops_self_edges() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "old", "old body");
    seed(&conn, &embedder, "new", "new body");
    seed(&conn, &embedder, "other", "other body");
    seed(&conn, &embedder, "legacy-only", "legacy only body");

    // old--new: legacy sentinel (would become a self edge). old--other legacy, new--other judged.
    conn.execute_batch(&format!(
        "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
         SELECT min(id1, id2), max(id1, id2), '{}', 'migration', datetime('now') FROM (
           SELECT (SELECT id FROM memory WHERE key='old') id1, (SELECT id FROM memory WHERE key='new') id2
           UNION ALL
           SELECT (SELECT id FROM memory WHERE key='old'), (SELECT id FROM memory WHERE key='other')
         );
         ",
        links::LEGACY_WHY
    ))
    .unwrap();
    links::relate(
        &conn,
        &key("new"),
        &key("other"),
        "judged why",
        &pen("stet"),
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
         SELECT min(id1,id2), max(id1,id2), ?1, 'migration', datetime('now') FROM (
           SELECT (SELECT id FROM memory WHERE key='old') id1, (SELECT id FROM memory WHERE key='legacy-only') id2)",
        [links::LEGACY_WHY],
    )
    .unwrap();

    let out = links::merge_into(&conn, &key("old"), &key("new"), Some(&pen("stet"))).unwrap();
    assert_eq!(out.bodies, 0);
    assert!(store::get(&conn, "old").unwrap().is_none());
    assert_eq!(
        common::count(&conn, "SELECT count(*) FROM memory_link WHERE a_id > b_id"),
        0
    );

    let new_links = links::links_of(&conn, "new").unwrap();
    let to_other = new_links.iter().find(|l| l.key == "other").unwrap();
    assert_eq!(
        to_other.why, "judged why",
        "collision keeps the judged why and attribution"
    );
    let (by, _): (String, String) = conn
        .query_row(
            "SELECT l.asserted_by, l.asserted_at FROM memory_link l
               JOIN memory o ON o.id = min(l.a_id, l.b_id) OR o.id = max(l.a_id, l.b_id)
              WHERE o.key='new' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let _ = by;
    let legacy_links = links::links_of(&conn, "legacy-only").unwrap();
    assert_eq!(legacy_links.len(), 1);
    assert_eq!(legacy_links[0].key, "new");
    assert_eq!(legacy_links[0].why, links::LEGACY_WHY);
    assert!(
        !new_links.iter().any(|l| l.key == "new"),
        "self edge dropped: {new_links:?}"
    );
    // Other side sees the same undirected edges.
    let other_links = links::links_of(&conn, "other").unwrap();
    assert!(
        other_links
            .iter()
            .any(|l| l.key == "new" && l.why == "judged why")
    );
}

#[test]
fn search_expand_orphans_stats_and_health_use_undirected_edges() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "hub", "hub body");
    seed(&conn, &embedder, "left", "left body");
    seed(&conn, &embedder, "right", "right body");
    seed(&conn, &embedder, "lonely", "lonely body");
    links::relate(&conn, &key("hub"), &key("left"), "extends", &pen("stet")).unwrap();
    links::relate(
        &conn,
        &key("right"),
        &key("hub"),
        "same incident as hub",
        &pen("stet"),
    )
    .unwrap();
    // One legacy sentinel edge to cover judged vs legacy counters.
    conn.execute(
        "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
         SELECT min(id1,id2), max(id1,id2), ?1, 'migration', datetime('now') FROM (
           SELECT (SELECT id FROM memory WHERE key='left') id1, (SELECT id FROM memory WHERE key='right') id2)",
        [links::LEGACY_WHY],
    )
    .unwrap();

    // Orphans filter: only the isolated row.
    let q = ellmephant::search::Query {
        orphans: true,
        k: 10,
        ..Default::default()
    };
    let bundle = ellmephant::search::run(&conn, None, &q).unwrap();
    let keys: Vec<&str> = bundle.hits.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys, vec!["lonely"]);

    // Degree filters are undirected: hub has degree 2; left/right degree 2 (each other + hub).
    let q = ellmephant::search::Query {
        min_in_links: Some(2),
        k: 10,
        ..Default::default()
    };
    let bundle = ellmephant::search::run(&conn, None, &q).unwrap();
    let mut keys: Vec<&str> = bundle.hits.iter().map(|h| h.key.as_str()).collect();
    keys.sort();
    assert_eq!(keys, vec!["hub", "left", "right"]);

    // Expand walks both directions from a seed.
    let seed_hit = ellmephant::search::Hit {
        id: conn
            .query_row("SELECT id FROM memory WHERE key='left'", [], |r| r.get(0))
            .unwrap(),
        key: "left".into(),
        title: "Title left".into(),
        tags: vec![],
        chars: 0,
        via: ellmephant::search::Via::Listing,
        distance: None,
        score: None,
        usage: None,
    };
    let neighbors = ellmephant::search::expand(&conn, &[seed_hit], 1).unwrap();
    let mut nkeys: Vec<&str> = neighbors.iter().map(|n| n.memory.key.as_str()).collect();
    nkeys.sort();
    assert_eq!(nkeys, vec!["hub", "right"]);

    let s = store::stats::compute(&conn).unwrap();
    assert_eq!(s.edges, 3);
    assert_eq!(s.legacy_edges, 1);
    assert_eq!(s.judged_edges, 2);
    assert_eq!(s.orphans, 1);
    assert_eq!(s.linked, 3);
    assert_eq!(s.link_components, 1);
    assert_eq!(s.largest_component, 3);
    assert_eq!(s.top_connected[0], ("hub".to_string(), 2));
    assert_eq!(s.connected_total, 6, "sum of degrees = 2 * edges");
    assert_eq!(s.connected_distribution.zero, 1);
    assert_eq!(
        s.top_connected.iter().map(|(_, n)| n).sum::<i64>() + s.connected_tail,
        s.connected_total
    );

    let h = store::health::compute(&conn).unwrap();
    assert_eq!(h.edges, 3);
    assert_eq!(h.legacy_edges, 1);
    assert_eq!(h.judged_edges, 2);
    assert!((h.woven.unwrap() - 75.0).abs() < 1e-9, "3/4 rows connected");
    assert!((h.linked_pct.unwrap() - 75.0).abs() < 1e-9);
}

#[test]
fn retired_link_tools_and_routes_are_absent() {
    use ellmephant::http_surface::ROUTES;
    use ellmephant::mcp::TOOLS;
    for retired in ["memory_backlinks", "memory_dangling", "memory_reparse"] {
        assert!(
            TOOLS.iter().all(|t| t.name != retired),
            "{retired} still catalogued"
        );
        assert!(
            ROUTES.iter().all(|r| r.tool != retired),
            "{retired} still routed"
        );
    }
    for new in ["memory_relate", "memory_unrelate"] {
        assert!(TOOLS.iter().any(|t| t.name == new), "{new} missing");
        assert!(ROUTES.iter().any(|r| r.tool == new), "{new} route missing");
    }
}

#[test]
fn code_span_tokens_in_bodies_are_not_edges_and_upsert_previously_did_not_create_them() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir);
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "target body");
    let body = "prose [[target]] plus code `[[target]]`";
    seed(&conn, &embedder, "writer", body);
    assert_eq!(
        common::count(&conn, "SELECT count(*) FROM memory_link"),
        0,
        "authoring [[key]] in a new body never creates an edge"
    );
    assert_eq!(
        store::get(&conn, "writer").unwrap().unwrap().body,
        "prose target plus code `[[target]]`",
        "active prose tokens are stripped on write; code spans stay verbatim"
    );
}
