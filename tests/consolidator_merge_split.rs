use crate::common;

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::consolidator::{self, SplitPart};
use ellmephant::store::{self, Memory, links};
use rusqlite::Connection;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    seed_pens(&conn);
    (dir, conn)
}

fn seed_pens(conn: &Connection) {
    let sql = "INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('estate', 'self', NULL);
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'james'));
               INSERT OR IGNORE INTO pen (name, kind, parent_id) VALUES ('cline', 'self', (SELECT id FROM pen WHERE name = 'james'));";
    conn.execute_batch(sql).expect("seed pens");
}

fn pen(name: &str) -> Pen {
    Pen::new(name).expect("pen")
}

fn key(name: &str) -> Key {
    Key::new(name).expect("key")
}

fn add_memory(
    conn: &Connection,
    key_name: &str,
    title: &str,
    body: &str,
    owner: &str,
    audience: &str,
) -> i64 {
    add_memory_with_tags(conn, key_name, title, body, owner, audience, &[])
}

fn add_memory_with_tags(
    conn: &Connection,
    key_name: &str,
    title: &str,
    body: &str,
    owner: &str,
    _audience: &str,
    tags: &[&str],
) -> i64 {
    store::add(
        conn,
        &Memory {
            key: key(key_name),
            title: title.to_string(),
            body: body.to_string(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            asserted_by: Some(pen(owner)),
            ..Default::default()
        },
    )
    .expect("add memory")
    .0
}

fn memory(conn: &Connection, key_name: &str) -> Memory {
    store::get(conn, key_name)
        .expect("get")
        .unwrap_or_else(|| panic!("missing memory {key_name}"))
}

fn links_of(conn: &Connection, key_name: &str) -> Vec<String> {
    let mut keys: Vec<String> = links::links_of(conn, key_name)
        .expect("links")
        .into_iter()
        .map(|l| l.key)
        .collect();
    keys.sort();
    keys
}

fn queued(conn: &Connection, key_name: &str) -> bool {
    let slug = format!("memory:{key_name}");
    let found: i64 = conn
        .query_row(
            "SELECT count(*) FROM encode_queue WHERE keyslug = ?1",
            [slug],
            |r| r.get(0),
        )
        .expect("queue count");
    found > 0
}

fn decisions(conn: &Connection) -> Vec<(i64, String, Option<String>, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT id, kind, actor, detail FROM record
              WHERE source = 'consolidator'
              ORDER BY id",
        )
        .expect("prepare");
    stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get::<_, String>(1)?,
            r.get(2)?,
            r.get::<_, String>(3)?,
        ))
    })
    .expect("query")
    .map(|r| r.expect("record"))
    .collect()
}

/// The whole consolidator decision row (summary, subject, detail) must never carry
/// memory body text or memory keys: record_list and record_search are unscoped.
fn assert_no_record_leak(conn: &Connection, private: &[&str]) {
    let mut stmt = conn
        .prepare(
            "SELECT coalesce(subject, '') || char(10) || summary || char(10) || coalesce(detail, '')
               FROM record WHERE source = 'consolidator'",
        )
        .expect("prepare");
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();
    let all = rows.join("\n");
    for needle in private {
        assert!(
            !all.contains(needle),
            "consolidator record leaks `{needle}`: {all}"
        );
    }
}

fn subjects(conn: &Connection) -> Vec<Option<String>> {
    let mut stmt = conn
        .prepare("SELECT subject FROM record WHERE source = 'consolidator' ORDER BY id")
        .expect("prepare");
    stmt.query_map([], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("subject"))
        .collect()
}

#[test]
fn split_turns_source_into_hub_with_linked_parts_versions_queue_and_record() {
    let (_dir, conn) = store();
    add_memory_with_tags(
        &conn,
        "wide",
        "Wide subject",
        "alpha fact\nbeta fact",
        "stet",
        "public",
        &["aspect"],
    );
    add_memory(
        &conn,
        "referrer",
        "Referrer",
        "see [[wide]]",
        "stet",
        "public",
    );
    links::relate(
        &conn,
        &key("referrer"),
        &key("wide"),
        "extends",
        &pen("stet"),
    )
    .unwrap();
    let before = memory(&conn, "wide").body;
    let out = consolidator::split(
        &conn,
        &key("wide"),
        vec![
            SplitPart {
                key: key("part-a"),
                title: "Part A".to_string(),
                body: "alpha fact".to_string(),
                tags: None,
            },
            SplitPart {
                key: key("part-b"),
                title: "Part B".to_string(),
                body: "beta fact".to_string(),
                tags: Some(vec!["beta".to_string()]),
            },
        ],
        Some(&pen("stet")),
    )
    .expect("split");

    assert_eq!(out.source.as_str(), "wide");
    assert_eq!(out.hub.as_str(), "wide");
    assert_eq!(
        out.parts.iter().map(Key::as_str).collect::<Vec<_>>(),
        vec!["part-a", "part-b"]
    );
    assert_eq!(out.before_chars, before.chars().count());
    assert!(out.after_chars > out.before_chars);

    let hub = memory(&conn, "wide");
    assert_eq!(hub.title, "Wide subject");
    assert_eq!(hub.tags, vec!["aspect".to_string()]);
    assert!(hub.body.contains("part-a"), "{}", hub.body);
    assert!(hub.body.contains("part-b"), "{}", hub.body);
    assert!(!hub.body.contains("[["), "{}", hub.body);
    assert_eq!(
        links_of(&conn, "wide"),
        vec!["part-a", "part-b", "referrer"]
    );

    let part_a = memory(&conn, "part-a");
    assert_eq!(part_a.title, "Part A");
    assert_eq!(part_a.tags, vec!["aspect".to_string()]);
    assert!(part_a.body.starts_with("alpha fact"), "{}", part_a.body);
    assert!(!part_a.body.contains("[["), "{}", part_a.body);
    assert_eq!(links_of(&conn, "part-a"), vec!["part-b", "wide"]);

    let part_b = memory(&conn, "part-b");
    assert_eq!(part_b.tags, vec!["beta".to_string()]);
    assert!(part_b.body.starts_with("beta fact"), "{}", part_b.body);
    assert!(!part_b.body.contains("[["), "{}", part_b.body);
    assert_eq!(links_of(&conn, "part-b"), vec!["part-a", "wide"]);

    assert_eq!(memory(&conn, "referrer").body, "see wide");
    let hub_links = links::links_of(&conn, "wide").unwrap();
    let referrer = hub_links.iter().find(|l| l.key == "referrer").unwrap();
    assert_eq!(
        referrer.why, "extends",
        "incoming judged edge stays on the hub"
    );
    let hub_part = hub_links.iter().find(|l| l.key == "part-a").unwrap();
    assert_eq!(hub_part.why, "split hub/part of wide");

    let history = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "wide")
        .expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].note.as_deref(),
        Some("split into part-a, part-b")
    );
    let snapshot = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "wide", 1)
        .expect("version")
        .expect("snapshot");
    assert_eq!(snapshot["body"], before);
    assert!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "part-a")
            .expect("history")
            .is_empty()
    );

    for k in ["wide", "part-a", "part-b"] {
        assert!(queued(&conn, k), "{k} should be queued for encode");
    }

    let rows = decisions(&conn);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, out.record_id);
    assert_eq!(rows[0].1, "run");
    assert_eq!(rows[0].2.as_deref(), Some("stet"));
    let detail: serde_json::Value = serde_json::from_str(&rows[0].3).expect("detail json");
    assert_eq!(detail["action"], "split");
    assert_eq!(detail["outcome"], "ok");
    assert_eq!(detail["before"]["chars"], before.chars().count());
    assert_eq!(
        detail["after"]["chars"].as_u64().map(|v| v as usize),
        Some(out.after_chars)
    );
    assert_eq!(detail["parts"], 2);
    assert_eq!(subjects(&conn), vec![Some("consolidator".to_string())]);
    assert_no_record_leak(
        &conn,
        &[
            "wide",
            "part-a",
            "part-b",
            "alpha fact",
            "beta fact",
            "Wide subject",
        ],
    );
}

#[test]
fn split_refuses_foreign_owner_existing_destination_and_protected_source() {
    let (_dir, conn) = store();
    add_memory(&conn, "wide", "Wide", "one\ntwo", "stet", "public");
    let before = memory(&conn, "wide");

    add_memory(&conn, "taken", "Taken", "already here", "stet", "public");
    let collision = consolidator::split(
        &conn,
        &key("wide"),
        vec![SplitPart {
            key: key("taken"),
            title: "Taken".to_string(),
            body: "one".to_string(),
            tags: None,
        }],
        Some(&pen("stet")),
    )
    .expect_err("split must not overwrite an existing key");
    assert!(
        collision.to_string().contains("already exists"),
        "{collision}"
    );
    assert_eq!(memory(&conn, "wide").body, before.body);
    assert!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "wide")
            .expect("history")
            .is_empty()
    );

    add_memory_with_tags(
        &conn,
        "vault",
        "Vault",
        "one\ntwo",
        "stet",
        "public",
        &[store::PROTECTED],
    );
    let protected = consolidator::split(
        &conn,
        &key("vault"),
        vec![SplitPart {
            key: key("vault-part"),
            title: "Part".to_string(),
            body: "one".to_string(),
            tags: None,
        }],
        Some(&pen("stet")),
    )
    .expect_err("protected source needs a live lease");
    assert!(protected.to_string().contains("PROTECTED"), "{protected}");
    assert!(store::get(&conn, "vault-part").expect("get").is_none());
    assert!(decisions(&conn).is_empty());
}

#[test]
fn split_refuses_to_mint_a_dated_part_key() {
    let (_dir, conn) = store();
    let embedder = HashEmbedder::new(4);
    let source = "cleanout-2026-12-13-diffs";
    let original = "one\ntwo";
    common::seed_dated_now(
        &conn,
        &embedder,
        &Memory {
            key: key(source),
            title: "Cleanout".to_string(),
            body: original.to_string(),
            asserted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .expect("seed legacy dated source");
    let part = format!("{source}-part-2");
    let err = consolidator::split(
        &conn,
        &key(source),
        vec![SplitPart {
            key: key(&part),
            title: "Continuation".to_string(),
            body: "two".to_string(),
            tags: None,
        }],
        Some(&pen("stet")),
    )
    .expect_err("split must not mint a dated part key");
    assert!(err.to_string().contains("date"), "{err}");
    assert!(err.to_string().contains("2026-12-13"), "{err}");
    assert!(
        store::get(&conn, &part).expect("get").is_none(),
        "the dated part was not created"
    );
    assert_eq!(memory(&conn, source).body, original);
    assert!(decisions(&conn).is_empty());
}

#[test]
fn split_is_one_transaction_and_rolls_back_every_part_on_failure() {
    let (_dir, conn) = store();
    add_memory(&conn, "wide", "Wide", "one\ntwo", "stet", "public");
    let before = memory(&conn, "wide");
    let oversized = "x".repeat(store::MAX_BODY_CHARS + 1);
    let err = consolidator::split(
        &conn,
        &key("wide"),
        vec![
            SplitPart {
                key: key("part-a"),
                title: "Part A".to_string(),
                body: "one".to_string(),
                tags: None,
            },
            SplitPart {
                key: key("part-b"),
                title: "Part B".to_string(),
                body: oversized,
                tags: None,
            },
        ],
        Some(&pen("stet")),
    )
    .expect_err("oversized part rolls the split back");
    assert!(err.to_string().contains("too long"), "{err}");
    assert_eq!(memory(&conn, "wide").body, before.body);
    assert!(store::get(&conn, "part-a").expect("get").is_none());
    assert!(store::get(&conn, "part-b").expect("get").is_none());
    assert!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "wide")
            .expect("history")
            .is_empty()
    );
    assert!(!queued(&conn, "part-a"));
    assert!(decisions(&conn).is_empty());
}

#[test]
fn rebalance_moves_a_line_with_versions_links_queue_and_record() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "source",
        "Source",
        "keep this\nmove me [[target]]\nlast line",
        "stet",
        "public",
    );
    add_memory(&conn, "dest", "Dest", "existing", "stet", "public");
    add_memory(&conn, "target", "Target", "target body", "stet", "public");
    links::relate(
        &conn,
        &key("source"),
        &key("target"),
        "extends",
        &pen("stet"),
    )
    .unwrap();
    let source_before = memory(&conn, "source").body;
    let dest_before = memory(&conn, "dest").body;
    let out = consolidator::rebalance(
        &conn,
        &key("source"),
        &key("dest"),
        "move me target",
        Some(&pen("stet")),
    )
    .expect("rebalance");

    assert_eq!(out.from.as_str(), "source");
    assert_eq!(out.to.as_str(), "dest");
    assert_eq!(out.fact, "move me target");
    assert_eq!(out.from_chars_before, source_before.chars().count());
    assert_eq!(out.from_chars_after, "keep this\nlast line".chars().count());
    assert_eq!(out.to_chars_before, dest_before.chars().count());
    assert!(out.to_chars_after > out.to_chars_before);

    assert_eq!(memory(&conn, "source").body, "keep this\nlast line");
    assert_eq!(memory(&conn, "dest").body, "existing\nmove me target");
    assert!(
        source_before.starts_with("keep this\nmove me target"),
        "active tokens are stripped when the row is written"
    );
    assert!(
        links_of(&conn, "source").contains(&"target".to_string()),
        "rebalance moves prose only; judged edges stay by row id"
    );
    assert!(!links_of(&conn, "dest").contains(&"target".to_string()));

    let source_history =
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "source")
            .expect("history");
    assert_eq!(source_history.len(), 1);
    assert_eq!(source_history[0].note.as_deref(), Some("rebalance to dest"));
    let source_snapshot =
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "source", 1)
            .expect("version")
            .expect("snapshot");
    assert_eq!(source_snapshot["body"], source_before);

    let dest_history =
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "dest")
            .expect("history");
    assert_eq!(dest_history.len(), 1);
    assert_eq!(
        dest_history[0].note.as_deref(),
        Some("rebalance from source")
    );
    let dest_snapshot =
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "dest", 1)
            .expect("version")
            .expect("snapshot");
    assert_eq!(dest_snapshot["body"], dest_before);

    assert!(queued(&conn, "source"));
    assert!(queued(&conn, "dest"));

    let rows = decisions(&conn);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, out.record_id);
    assert_eq!(rows[0].1, "run");
    assert_eq!(rows[0].2.as_deref(), Some("stet"));
    let detail: serde_json::Value = serde_json::from_str(&rows[0].3).expect("detail json");
    assert_eq!(detail["action"], "rebalance");
    assert_eq!(detail["outcome"], "ok");
    assert_eq!(
        detail["before_chars"],
        source_before.chars().count() as u64 + dest_before.chars().count() as u64
    );
    assert_eq!(
        detail["after_chars"].as_u64().map(|v| v as usize),
        Some(out.from_chars_after + out.to_chars_after)
    );
    assert_no_record_leak(
        &conn,
        &[
            "source",
            "dest",
            "move me",
            "keep this",
            "last line",
            "existing",
            "target body",
        ],
    );
}

#[test]
fn rebalance_matches_normalized_substring_and_refuses_absent_empty_and_foreign() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "messy",
        "Messy",
        "prefix   mov  able  suffix\nother",
        "stet",
        "public",
    );
    add_memory(&conn, "dest", "Dest", "base", "stet", "public");
    consolidator::rebalance(
        &conn,
        &key("messy"),
        &key("dest"),
        "mov able",
        Some(&pen("stet")),
    )
    .expect("substring move");
    assert_eq!(memory(&conn, "messy").body, "prefix suffix\nother");
    assert_eq!(memory(&conn, "dest").body, "base\nmov able");

    let absent = consolidator::rebalance(
        &conn,
        &key("messy"),
        &key("dest"),
        "not present",
        Some(&pen("stet")),
    )
    .expect_err("absent fact refused");
    assert!(
        absent.to_string().contains("not in the source body"),
        "{absent}"
    );

    add_memory(&conn, "only", "Only", "the only fact", "stet", "public");
    let empty = consolidator::rebalance(
        &conn,
        &key("only"),
        &key("dest"),
        "the only fact",
        Some(&pen("stet")),
    )
    .expect_err("empty source refused");
    let text = empty.to_string();
    assert!(text.contains("empty"), "{text}");
    assert!(text.contains("memory_merge"), "{text}");
    assert!(text.contains("memory_delete"), "{text}");
    assert_eq!(memory(&conn, "only").body, "the only fact");
    assert_eq!(memory(&conn, "dest").body, "base\nmov able");
}

#[test]
fn merge_keeps_dead_key_history_repoints_links_and_records_the_decision() {
    let (_dir, conn) = store();
    add_memory(&conn, "old", "Old", "shared\nold only", "stet", "public");
    add_memory(&conn, "new", "New", "shared", "stet", "public");
    add_memory(&conn, "ref", "Ref", "see [[old]]", "stet", "public");
    links::relate(&conn, &key("ref"), &key("old"), "extends", &pen("stet")).unwrap();
    let out =
        links::merge_into(&conn, &key("old"), &key("new"), Some(&pen("stet"))).expect("merge");
    assert_eq!(out.integrated, vec!["old only".to_string()]);
    assert_eq!(memory(&conn, "new").body, "shared\nold only");
    assert_eq!(
        memory(&conn, "ref").body,
        "see old",
        "merge does not rewrite unrelated bodies; the token was stripped on write"
    );
    assert_eq!(links_of(&conn, "ref"), vec!["new"], "edges remap by id");
    assert!(store::get(&conn, "old").expect("get").is_none());

    let dead = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "old")
        .expect("history");
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].note.as_deref(), Some("merge into new"));
    let dead_snapshot =
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "old", 1)
            .expect("version")
            .expect("snapshot");
    assert_eq!(dead_snapshot["body"], "shared\nold only");

    let keeper = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "new")
        .expect("history");
    assert_eq!(keeper.len(), 1);
    assert_eq!(keeper[0].note.as_deref(), Some("merge from old"));
    let keeper_snapshot =
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "new", 1)
            .expect("version")
            .expect("snapshot");
    assert_eq!(keeper_snapshot["body"], "shared");

    let rows = decisions(&conn);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "run");
    assert_eq!(rows[0].2.as_deref(), Some("stet"));
    let detail: serde_json::Value = serde_json::from_str(&rows[0].3).expect("detail json");
    assert_eq!(detail["action"], "merge");
    assert_eq!(detail["outcome"], "ok");
    assert_eq!(detail["integrated"], 1);
    assert_eq!(
        detail["before"]["from"]["chars"],
        "shared\nold only".chars().count()
    );
    assert_eq!(
        detail["after"]["into"]["chars"],
        "shared\nold only".chars().count()
    );
    assert_no_record_leak(
        &conn,
        &["old", "new", "ref", "shared", "old only", "see old"],
    );
}

#[test]
fn fold_records_a_content_free_decision() {
    let (_dir, conn) = store();
    add_memory(
        &conn,
        "keeper",
        "Keeper title",
        "shared line",
        "stet",
        "public",
    );
    add_memory(
        &conn,
        "donor",
        "Donor title",
        "shared line\nprivate donor fact",
        "stet",
        "public",
    );
    let out =
        links::fold_into(&conn, &key("donor"), &key("keeper"), Some(&pen("stet"))).expect("fold");
    assert!(out.changed);
    assert_eq!(out.integrated, vec!["private donor fact".to_string()]);

    let rows = decisions(&conn);
    assert_eq!(rows.len(), 1);
    assert_eq!(subjects(&conn), vec![Some("consolidator".to_string())]);
    let detail: serde_json::Value = serde_json::from_str(&rows[0].3).expect("detail json");
    assert_eq!(detail["action"], "grow");
    assert_eq!(detail["outcome"], "ok");
    assert_eq!(detail["integrated"], 1);
    assert_eq!(
        detail["before"]["into"]["chars"],
        "shared line".chars().count()
    );
    assert_eq!(
        detail["after"]["into"]["chars"],
        "shared line\nprivate donor fact".chars().count()
    );
    assert_no_record_leak(
        &conn,
        &[
            "keeper",
            "donor",
            "Keeper title",
            "Donor title",
            "shared line",
            "private donor fact",
        ],
    );
}

mod doors {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use ellmephant::config::Config;
    use ellmephant::http::{HttpState, LockWatch};
    use ellmephant::mcp::{MemoryServer, http_router};
    use ellmephant::model::Spec;
    use ellmephant::store::session::Session;
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use tower::ServiceExt as _;

    fn session(paths: &Paths) -> Session {
        paths.ensure().expect("store root");
        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        cfg.validate().expect("valid config");
        let spec = Spec::from_config(&cfg, paths);
        Session::open(paths.clone(), cfg, spec)
            .expect("open session")
            .with_embedder(Box::new(HashEmbedder::new(64)))
    }

    async fn http_call(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = match body {
            Some(b) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn mcp_and_http_doors_round_trip_split_and_rebalance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::from_root(dir.path());
        let conn = db::open(&paths).expect("open store");
        seed_pens(&conn);
        conn.execute(
            "INSERT OR REPLACE INTO pen_credential (pen_id, hash, issued_by)
             SELECT id, ?2, NULL FROM pen WHERE name = ?1",
            rusqlite::params!["stet", ellmephant::store::credential::digest("secret")],
        )
        .expect("credential");
        add_memory(
            &conn,
            "mcp-wide",
            "MCP Wide",
            "one line\ntwo line",
            "stet",
            "public",
        );
        add_memory(
            &conn,
            "mcp-from",
            "MCP From",
            "keep\nmovable fact",
            "stet",
            "public",
        );
        add_memory(&conn, "mcp-to", "MCP To", "base", "stet", "public");
        add_memory(
            &conn,
            "http-wide",
            "HTTP Wide",
            "one line\ntwo line",
            "stet",
            "public",
        );
        add_memory(
            &conn,
            "http-from",
            "HTTP From",
            "keep\nmovable fact",
            "stet",
            "public",
        );
        add_memory(&conn, "http-to", "HTTP To", "base", "stet", "public");
        drop(conn);

        let s = session(&paths);
        let server = MemoryServer::new(s).with_identity("stet");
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
        let call = |name: &'static str, args: serde_json::Value| {
            let client = client.clone();
            async move {
                let result = client
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(args.as_object().expect("object").clone()),
                    )
                    .await
                    .expect("tool call");
                (
                    result.is_error.unwrap_or(false),
                    result
                        .content
                        .iter()
                        .find_map(|c| c.as_text())
                        .map(|t| t.text.clone())
                        .unwrap_or_default(),
                )
            }
        };

        let (err, body) = call(
            "memory_split",
            serde_json::json!({
                "key": "mcp-wide",
                "parts": [
                    { "key": "mcp-part-a", "title": "A", "body": "one line" },
                    { "key": "mcp-part-b", "title": "B", "body": "two line" }
                ]
            }),
        )
        .await;
        assert!(!err, "{body}");
        assert!(body.contains("\"hub\":\"mcp-wide\""), "{body}");
        assert!(body.contains("mcp-part-a"), "{body}");

        let (err, body) = call(
            "memory_rebalance",
            serde_json::json!({ "from": "mcp-from", "to": "mcp-to", "fact": "movable fact" }),
        )
        .await;
        assert!(!err, "{body}");
        assert!(body.contains("\"from_chars_after\""), "{body}");
        handle.abort();

        let cfg = Config {
            model: "fake-hash-v1".to_string(),
            dim: 64,
            ..Config::default()
        };
        let watch = Arc::new(LockWatch::new());
        let state = HttpState::new(paths.clone(), cfg, Arc::clone(&watch), Instant::now());
        let server = MemoryServer::with_watch(Arc::new(Mutex::new(session(&paths))), watch);
        let app = http_router(server, "127.0.0.1", state);
        let auth = [("X-Stet-From", "stet"), ("X-Stet-Auth", "secret")];

        let (status, body) = http_call(
            &app,
            "POST",
            "/memory/http-wide/split?format=json",
            Some(
                &serde_json::json!({
                    "parts": [
                        { "key": "http-part-a", "title": "A", "body": "one line" },
                        { "key": "http-part-b", "title": "B", "body": "two line" }
                    ]
                })
                .to_string(),
            ),
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("\"hub\":\"http-wide\""), "{body}");

        let (status, body) = http_call(
            &app,
            "POST",
            "/memory/http-from/rebalance?format=json",
            Some(&serde_json::json!({ "to": "http-to", "fact": "movable fact" }).to_string()),
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("\"to\":\"http-to\""), "{body}");

        let (status, body) = http_call(
            &app,
            "POST",
            "/memory/http-from/rebalance?format=json",
            Some(&serde_json::json!({ "to": "http-to", "fact": "absent" }).to_string()),
            &auth,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}
