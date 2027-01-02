use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::{self, Memory};

use crate::common;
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
