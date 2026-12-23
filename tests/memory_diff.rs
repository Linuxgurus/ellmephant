mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::names::{Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::consistency::state_vs_record;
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

#[test]
fn state_vs_record_shows_current_text_beside_its_versions() {
    let (_dir, conn) = open();
    let key = Key::new("checked").unwrap();
    store::add(
        &conn,
        &Memory {
            key: key.clone(),
            title: "checked".into(),
            body: "old claim".into(),
            asserted_by: Some(Pen::new("james").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store::merge(
        &conn,
        &Patch {
            key: Some(key.clone()),
            body: Some("new claim".into()),
            acted_by: Some(Pen::new("cline").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();

    let view = state_vs_record(&conn, &Reader::everything(), &key, 5).unwrap();
    assert_eq!(view.current.body, "new claim");
    assert_eq!(view.current.last_written_by.as_deref(), Some("cline"));
    assert_eq!(view.versions.len(), 1);
    assert_eq!(view.versions[0].last_written_by.as_deref(), Some("james"));
    assert!(
        view.versions[0]
            .diff
            .iter()
            .any(|line| line.op == "-" && line.text == "old claim"),
        "{:?}",
        view.versions[0].diff
    );
    assert!(
        view.versions[0]
            .diff
            .iter()
            .any(|line| line.op == "+" && line.text == "new claim"),
        "{:?}",
        view.versions[0].diff
    );
    let value = serde_json::to_value(&view).unwrap();
    assert!(value["current"].get("recheck_by").is_none());
    assert!(value["current"].get("recheck_due").is_none());
}
