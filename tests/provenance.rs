use crate::common;

use common::{count, temp_store};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store::{self, Memory};

const DIM: usize = 8;

fn seeded(conn: &rusqlite::Connection, embedder: &HashEmbedder, key: &str) -> i64 {
    let mem = Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: "authored by james".to_string(),
        body: "the facts, as james asserted them".to_string(),
        asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
        ..Default::default()
    };
    common::add_now(conn, embedder, &mem).expect("add memory").0
}

fn pen(conn: &rusqlite::Connection, name: &str, parent: Option<&str>) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
        rusqlite::params![name, parent],
    )
    .expect("seed pen");
}

fn registry(conn: &rusqlite::Connection) {
    pen(conn, "cline", None);
    pen(conn, "james", Some("cline"));
}

fn provenance(conn: &rusqlite::Connection, id: i64) -> (String, Option<String>) {
    conn.query_row(
        "SELECT asserted_by, edited_by FROM memory WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .expect("provenance row")
}

#[test]
fn a_tag_only_write_moves_the_writer_and_not_the_author() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    registry(&conn);
    let id = seeded(&conn, &embedder, "handed-to-cline");

    let outcome = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("handed-to-cline").unwrap()),
            tags: Some(vec!["pen:cline".into()]),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
            ..Default::default()
        },
    )
    .expect("tag-only write");
    assert!(!outcome.queued, "tags are filing: no vector is owed");

    let (asserted, last_written) = provenance(&conn, id);
    assert_eq!(
        asserted, "james",
        "authorship is write-once: a tag pass may not take the row over"
    );
    assert_eq!(
        last_written.as_deref(),
        Some("cline"),
        "the writer names itself, so the move is visible"
    );

    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory_version"),
        0,
        "a tag write still creates no version"
    );
}

#[test]
fn a_body_write_by_another_pen_keeps_the_author_and_versions_itself() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    registry(&conn);
    let id = seeded(&conn, &embedder, "edited-later");

    common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("edited-later").unwrap()),
            body: Some("the facts, corrected by cline".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("cline").unwrap()),
            version_note: Some("correction".into()),
            ..Default::default()
        },
    )
    .expect("body write");

    let (asserted, last_written) = provenance(&conn, id);
    assert_eq!(
        asserted, "james",
        "the author of the document does not move"
    );
    assert_eq!(last_written.as_deref(), Some("cline"));
    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory_version"),
        1,
        "a document change still snapshots what it replaced"
    );
}

#[test]
fn the_same_pen_writing_again_is_not_a_change_of_either_fact() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    let id = seeded(&conn, &embedder, "james-again");

    common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("james-again").unwrap()),
            tags: Some(vec!["pen:james".into()]),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            ..Default::default()
        },
    )
    .expect("tag write");

    let (asserted, last_written) = provenance(&conn, id);
    assert_eq!(asserted, "james");
    assert_eq!(last_written.as_deref(), Some("james"));
}
