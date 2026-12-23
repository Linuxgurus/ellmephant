use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::{self, Memory};

mod common;
use common::temp_store;

const DIM: usize = 8;

fn registry(conn: &rusqlite::Connection, name: &str, parent: Option<&str>) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
        rusqlite::params![name, parent],
    )
    .expect("seed pen");
}

fn tree() -> (tempfile::TempDir, rusqlite::Connection) {
    let (dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    registry(&conn, "estate", None);
    registry(&conn, "james", Some("estate"));
    registry(&conn, "stet", Some("james"));
    registry(&conn, "cline", Some("james"));
    registry(&conn, "hand", Some("stet"));
    (dir, conn)
}

fn add(conn: &rusqlite::Connection, embedder: &HashEmbedder, key: &str, author: &str) {
    let mem = Memory {
        key: Key::new(key).unwrap(),
        title: format!("written by {author}"),
        body: "the facts".to_string(),
        asserted_by: Some(Pen::new(author).unwrap()),
        ..Default::default()
    };
    common::add_now(conn, embedder, &mem).expect("add memory");
}

fn rewrite(conn: &rusqlite::Connection, key: &str, author: &str) -> String {
    let patch = store::Patch {
        key: Some(Key::new(key).unwrap()),
        acted_by: Some(Pen::new(author).unwrap()),
        title: Some(format!("rewritten by {author}")),
        body: Some("changed".to_string()),
        asserted_by: Some(Pen::new(author).unwrap()),
        ..Default::default()
    };
    match store::merge(conn, &patch) {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_frozen_pen_cannot_write_while_its_rows_still_answer() {
    let (_dir, conn) = tree();
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "hand-work", "hand");

    let hand = Pen::new("hand").unwrap();
    let stet = Pen::new("stet").unwrap();
    let james = Pen::new("james").unwrap();
    let cline = Pen::new("cline").unwrap();

    let err = store::freeze(&conn, &hand, &cline).unwrap_err().to_string();
    assert!(
        err.contains("only that pen or one of its ancestors"),
        "{err}"
    );

    let frozen = store::freeze(&conn, &hand, &stet).unwrap();
    assert_eq!(frozen.pen, "hand");
    assert_eq!(frozen.frozen_by, "stet");
    assert!(!frozen.frozen_at.is_empty());

    let got = store::get(&conn, "hand-work").unwrap().unwrap();
    assert_eq!(got.body, "the facts", "a frozen pen's rows still answer");

    let err = rewrite(&conn, "hand-work", "hand");
    assert!(err.contains("is frozen"), "{err}");
    let err = rewrite(&conn, "hand-new", "hand");
    assert!(
        err.contains("is frozen"),
        "creating a new row is a write too: {err}"
    );

    let seen = store::whois(&conn, &james, &hand).unwrap();
    assert!(seen.frozen_at.is_some(), "whois reports the freeze");
    assert_eq!(seen.frozen_by.as_deref(), Some("stet"));

    store::unfreeze(&conn, &hand, &james).unwrap();
    assert!(rewrite(&conn, "hand-work", "hand").is_empty());
}

#[test]
fn who_can_lists_the_writers_the_tree_grants() {
    let (_dir, conn) = tree();
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "stets-note", "stet");

    let reader = Reader::pen(&Pen::new("cline").unwrap()).in_tree(&conn);
    let facts = store::who_can(&conn, &reader, &Key::new("stets-note").unwrap()).unwrap();
    assert_eq!(facts.owner.as_deref(), Some("stet"));
    assert!(!facts.commons);
    let names: Vec<&str> = facts.writers.iter().map(Pen::as_str).collect();
    assert_eq!(names, vec!["estate", "james", "stet"]);
    assert!(!names.contains(&"cline"), "a sibling may not write it");

    store::disclaim(
        &conn,
        &Key::new("stets-note").unwrap(),
        &Pen::new("stet").unwrap(),
        false,
    )
    .unwrap();
    let facts = store::who_can(&conn, &reader, &Key::new("stets-note").unwrap()).unwrap();
    assert!(facts.commons);
    assert_eq!(facts.owner.as_deref(), Some("commons"));
    assert!(facts.writers.iter().any(|p| p == "cline"));

    let err = store::who_can(&conn, &reader, &Key::new("missing").unwrap()).unwrap_err();
    assert!(err.to_string().contains("missing"));
}

#[test]
fn who_can_omits_a_frozen_pen() {
    let (_dir, conn) = tree();
    let embedder = HashEmbedder::new(DIM);
    add(&conn, &embedder, "stets-note", "stet");
    store::freeze(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("james").unwrap(),
    )
    .unwrap();
    let reader = Reader::pen(&Pen::new("james").unwrap()).in_tree(&conn);
    let facts = store::who_can(&conn, &reader, &Key::new("stets-note").unwrap()).unwrap();
    let names: Vec<&str> = facts.writers.iter().map(Pen::as_str).collect();
    assert_eq!(names, vec!["estate", "james"]);
}

#[test]
fn a_pen_declares_its_external_names_and_whois_reports_them() {
    let (_dir, conn) = tree();
    let james = Pen::new("james").unwrap();
    let stet = Pen::new("stet").unwrap();
    let first =
        store::declare_external_id(&conn, &james, "forge:git.vn.linuxguru.net", "jblack").unwrap();
    assert_eq!(first.namespace, "forge:git.vn.linuxguru.net");
    assert_eq!(first.name, "jblack");
    assert!(!first.declared.is_empty());

    let again =
        store::declare_external_id(&conn, &james, "forge:git.vn.linuxguru.net", "jblack").unwrap();
    assert_eq!(
        again.declared, first.declared,
        "declaring twice is idempotent"
    );

    let err = store::declare_external_id(&conn, &stet, "forge:git.vn.linuxguru.net", "jblack")
        .unwrap_err()
        .to_string();
    assert!(err.contains("already declared by james"), "{err}");

    store::declare_external_id(&conn, &james, "email", "james@linuxguru.net").unwrap();
    let plain = store::whois(&conn, &james, &james).unwrap();
    let names: Vec<(&str, &str)> = plain
        .identities
        .iter()
        .map(|i| (i.namespace.as_str(), i.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("email", "james@linuxguru.net"),
            ("forge:git.vn.linuxguru.net", "jblack"),
        ]
    );
    assert!(store::declare_external_id(&conn, &james, " ", "x").is_err());
}
