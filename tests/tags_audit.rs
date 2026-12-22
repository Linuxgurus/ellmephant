//! #255 — tag collisions and the tag-only merge.

mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::Pen;
use ellmephant::store::audience::Reader;
use ellmephant::store::tags;
use ellmephant::store::{self, Memory};
use rusqlite::Connection;

const DIM: usize = 64;

fn add(conn: &Connection, key: &str, tags_list: &[&str], owner: &str, audience: &str) {
    let audience = if audience.is_empty() {
        ellmephant::names::Audience::public()
    } else {
        TryInto::<ellmephant::names::Audience>::try_into(audience.to_string()).unwrap()
    };
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: format!("body of {key}"),
        tags: tags_list.iter().map(|s| s.to_string()).collect(),
        audience,
        asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(owner.to_string()).unwrap()),
        owner: Some(TryInto::<ellmephant::names::Pen>::try_into(owner.to_string()).unwrap()),
        ..Default::default()
    };
    let embedder = HashEmbedder::new(DIM);
    common::add_now(conn, &embedder, &mem).expect("add memory");
}

fn open() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn merge(
    conn: &Connection,
    caller: &str,
    from: &str,
    to: &str,
    dry_run: bool,
) -> tags::MergeReport {
    let reader = Reader::pen(&Pen::new(caller).unwrap())
        .in_tree(conn)
        .with_borrowed(conn);
    tags::merge_tags(conn, &reader, &Pen::new(caller).unwrap(), from, to, dry_run).expect("merge")
}

#[test]
fn collisions_find_case_plural_and_edit_distance_but_exclude_false_friends() {
    let (_dir, conn) = open();
    add(&conn, "hand-a", &["hands"], "tester", "");
    add(&conn, "hand-b", &["hand"], "tester", "");
    add(&conn, "decision-a", &["decisions"], "tester", "");
    add(&conn, "decision-b", &["decision"], "tester", "");
    add(&conn, "edit-a", &["gate"], "tester", "");
    add(&conn, "edit-b", &["gote"], "tester", "");
    add(&conn, "todo-a", &["todos"], "tester", "");
    add(&conn, "todo-b", &["todo"], "tester", "");
    add(&conn, "both", &["records", "record"], "tester", "");

    let out = tags::collisions(&conn, &Reader::everything()).unwrap();
    let find = |a: &str, b: &str| {
        out.pairs
            .iter()
            .find(|p| (p.a == a && p.b == b) || (p.a == b && p.b == a))
            .unwrap_or_else(|| panic!("missing pair {a}/{b} in {:?}", out.pairs))
    };
    assert_eq!(find("hands", "hand").rule, "singular/plural");
    assert_eq!(find("decisions", "decision").rule, "singular/plural");
    assert_eq!(find("gate", "gote").rule, "edit_distance_1");
    assert!(
        !out.pairs
            .iter()
            .any(|p| (p.a == "todo" && p.b == "todos") || (p.a == "todos" && p.b == "todo")),
        "todo/todos must be an explicit exclusion"
    );
    assert!(
        out.excluded
            .iter()
            .any(|e| (e.a == "todo" && e.b == "todos") || (e.a == "todos" && e.b == "todo"))
    );

    let dt = out
        .double_tagged
        .iter()
        .find(|d| d.tags == ["record", "records"] || d.tags == ["records", "record"])
        .expect("double-tagging is its own class");
    assert_eq!(dt.keys, vec!["both".to_string()]);
    let pair = find("records", "record");
    assert_eq!(pair.double_tagged, vec!["both".to_string()]);
}

#[test]
fn collisions_are_visible_scoped() {
    let (_dir, conn) = open();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('other', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    add(&conn, "seen-1", &["cats"], "tester", "");
    add(&conn, "seen-2", &["cat"], "tester", "");
    add(&conn, "seen-3", &["hands"], "tester", "");
    add(&conn, "seen-4", &["hand"], "tester", "");
    add(&conn, "hidden-1", &["hands"], "other", "pen:other");

    let visible = tags::collisions(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("tester").unwrap()),
    )
    .unwrap();
    let cats = visible
        .pairs
        .iter()
        .find(|p| (p.a == "cats" && p.b == "cat") || (p.a == "cat" && p.b == "cats"))
        .unwrap();
    assert_eq!(cats.a_count, 1);
    assert_eq!(cats.b_count, 1);
    assert!(
        !visible
            .pairs
            .iter()
            .any(|p| (p.a == "hands" && p.b == "hand") || (p.a == "hand" && p.b == "hands")),
        "a collision involving a row tester cannot see is absent, not redacted"
    );
    assert_eq!(visible.scope_info.rows, 4);
    assert_eq!(visible.scope_info.statement, "over the 4 rows you can see");

    let other = tags::collisions(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("other").unwrap()),
    )
    .unwrap();
    let hands = other
        .pairs
        .iter()
        .find(|p| (p.a == "hands" && p.b == "hand") || (p.a == "hand" && p.b == "hands"))
        .unwrap();
    assert_eq!(hands.a_count, 1);
    assert_eq!(hands.b_count, 2);
    assert!(hands.b_keys.contains(&"hidden-1".to_string()));
}

#[test]
fn dry_run_reports_changes_without_touching_rows_and_apply_is_tag_only() {
    let (_dir, conn) = open();
    add(&conn, "one", &["hands", "topic"], "tester", "");
    add(&conn, "two", &["hands"], "tester", "");
    let before_versions: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_version", [], |r| r.get(0))
        .unwrap();
    let before_queue: i64 = conn
        .query_row("SELECT COUNT(*) FROM encode_queue", [], |r| r.get(0))
        .unwrap();

    let dry = merge(&conn, "tester", "hands", "hand", true);
    assert!(dry.dry_run);
    assert_eq!(dry.changed.len(), 2);
    assert!(dry.refused.is_empty());
    assert_eq!(
        store::get(&conn, "one").unwrap().unwrap().tags,
        vec!["hands".to_string(), "topic".to_string()],
        "dry run writes nothing"
    );

    let applied = merge(&conn, "tester", "hands", "hand", false);
    assert!(!applied.dry_run);
    assert_eq!(applied.changed.len(), 2);
    let one = store::get(&conn, "one").unwrap().unwrap();
    assert_eq!(one.tags, vec!["hand".to_string(), "topic".to_string()]);
    assert_eq!(one.body, "body of one", "body is untouched");
    assert_eq!(one.edited_by.as_deref(), Some("tester"));
    let two = store::get(&conn, "two").unwrap().unwrap();
    assert_eq!(two.tags, vec!["hand".to_string()]);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM memory_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        before_versions,
        "tag-only merge takes no version snapshot"
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM encode_queue", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        before_queue,
        "tag-only merge does not queue a re-embed"
    );

    let again = merge(&conn, "tester", "hands", "hand", false);
    assert!(
        again.changed.is_empty(),
        "idempotent: nothing carries `hands` now"
    );
}

#[test]
fn a_row_owned_by_another_pen_is_refused_with_its_owner_named() {
    let (_dir, conn) = open();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('other', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id)
         VALUES ('tester', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    add(&conn, "mine", &["hands"], "tester", "");
    add(&conn, "theirs", &["hands"], "other", "");

    let out = merge(&conn, "tester", "hands", "hand", false);
    assert_eq!(out.changed.len(), 1);
    assert_eq!(out.changed[0].key, "mine");
    assert_eq!(out.refused.len(), 1);
    let refused = &out.refused[0];
    assert_eq!(refused.key, "theirs");
    assert_eq!(
        refused.owner.as_deref(),
        Some("other"),
        "the owner is named"
    );
    assert!(
        refused.reason.contains("may not write"),
        "{}",
        refused.reason
    );
    assert_eq!(
        store::get(&conn, "theirs").unwrap().unwrap().tags,
        vec!["hands".to_string()],
        "the refused row is untouched"
    );
}

#[test]
fn a_double_tagged_row_is_refused_so_merge_cannot_hide_the_bug() {
    let (_dir, conn) = open();
    add(&conn, "both", &["hands", "hand"], "tester", "");
    add(&conn, "only-from", &["hands"], "tester", "");

    let out = merge(&conn, "tester", "hands", "hand", false);
    assert_eq!(out.changed.len(), 1);
    assert_eq!(out.changed[0].key, "only-from");
    assert_eq!(out.refused.len(), 1);
    assert_eq!(out.refused[0].key, "both");
    assert!(
        out.refused[0].reason.contains("double-tagging"),
        "{}",
        out.refused[0].reason
    );
    assert_eq!(
        store::get(&conn, "both").unwrap().unwrap().tags,
        vec!["hand".to_string(), "hands".to_string()],
        "the double-tagged row is not silently 'fixed'"
    );
}

#[test]
fn false_friends_are_refused_and_protected_rows_need_their_lease() {
    let (_dir, conn) = open();
    add(&conn, "todo-row", &["todos"], "tester", "");

    // direct call for the error path: false friends refuse outright
    let reader = Reader::pen(&ellmephant::names::Pen::new("tester").unwrap())
        .in_tree(&conn)
        .with_borrowed(&conn);
    let err = tags::merge_tags(
        &conn,
        &reader,
        &Pen::new("tester").unwrap(),
        "todos",
        "todo",
        true,
    )
    .unwrap_err();
    assert!(err.to_string().contains("false friend"), "{err}");

    add(&conn, "locked", &["hands", "protected"], "tester", "");
    let out = merge(&conn, "tester", "hands", "hand", false);
    let refused = out
        .refused
        .iter()
        .find(|r| r.key == "locked")
        .expect("protected row refused without a lease");
    assert!(refused.reason.contains("PROTECTED"), "{}", refused.reason);
    assert_eq!(
        store::get(&conn, "locked").unwrap().unwrap().tags,
        vec!["hands".to_string(), "protected".to_string()]
    );
}
