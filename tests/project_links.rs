mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::names::{Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::links::{
    self, Kind, backlinks, dangling_edges, merge_into, rename, reparse,
};
use ellmephant::store::{self, Memory, project};
use rusqlite::Connection;

const DIM: usize = 8;

fn memory(key: &str, body: &str) -> Memory {
    Memory {
        key: Key::new(key).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

fn seed(conn: &Connection, embedder: &HashEmbedder, key: &str, body: &str) {
    common::add_now(conn, embedder, &memory(key, body)).expect("add");
}

fn project_fixture(key: &str, state: &str) -> project::Project {
    project::Project {
        key: key.to_string(),
        title: key.to_string(),
        state: state.to_string(),
        ..Default::default()
    }
}

fn project_edges(conn: &Connection) -> Vec<(String, String, String)> {
    conn.prepare(
        "SELECT project_key, to_key, to_type FROM project_link
          ORDER BY project_key, to_key, to_type",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

#[test]
fn project_state_derives_typed_edges_and_dangling_names_the_project() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    project::upsert(&conn, &project_fixture("other", ""), None).expect("other project");

    project::upsert(
        &conn,
        &project_fixture(
            "work",
            "see [[target]], `[[code-skip]]`, [[missing-mem]], [[prj:other]], [[prj:missing-prj]], [[prj:work]]",
        ),
        None,
    )
    .expect("work project");

    assert_eq!(
        project_edges(&conn),
        vec![
            (
                "work".to_string(),
                "missing-mem".to_string(),
                "memory".to_string()
            ),
            (
                "work".to_string(),
                "missing-prj".to_string(),
                "project".to_string()
            ),
            (
                "work".to_string(),
                "other".to_string(),
                "project".to_string()
            ),
            (
                "work".to_string(),
                "target".to_string(),
                "memory".to_string()
            ),
        ],
        "the project source is keyed by its name; code spans create no edge; self project link is dropped"
    );

    let dangling = dangling_edges(&conn, &Reader::everything()).unwrap();
    assert_eq!(dangling.len(), 2, "{dangling:?}");
    let missing_mem = dangling
        .iter()
        .find(|e| e.to_key == "missing-mem")
        .expect("missing memory edge");
    assert_eq!(missing_mem.from_key, "work");
    assert_eq!(missing_mem.from_type, Kind::Project);
    assert_eq!(missing_mem.to_type, Kind::Memory);
    let missing_prj = dangling
        .iter()
        .find(|e| e.to_key == "missing-prj")
        .expect("missing project edge");
    assert_eq!(missing_prj.from_key, "work");
    assert_eq!(missing_prj.from_type, Kind::Project);
    assert_eq!(missing_prj.to_type, Kind::Project);
    assert_eq!(
        store::stats::compute(&conn, &Reader::everything())
            .unwrap()
            .dangling,
        2,
        "stats counts the project's missing targets with the memory graph"
    );

    let audit = links::audit(&conn, &Reader::everything()).unwrap();
    let wire = ellmephant::wire::links::dangling_to_wire_json(&audit).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(
        value["cols"],
        serde_json::json!(["from", "to", "to_type", "from_type"])
    );
    let row = value["dangling"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[1] == "missing-mem")
        .expect("wire row");
    assert_eq!(row[0], serde_json::json!("work"));
    assert_eq!(row[2], serde_json::json!("memory"));
    assert_eq!(row[3], serde_json::json!("project"));

    project::upsert(
        &conn,
        &project_fixture("work", "only [[other]] memory"),
        None,
    )
    .expect("replace state");
    assert_eq!(
        project_edges(&conn),
        vec![(
            "work".to_string(),
            "other".to_string(),
            "memory".to_string()
        )],
        "upsert replaces the project's previous edges"
    );
}

#[test]
fn goal_and_title_are_not_parsed_and_preload_stays_separate() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");

    project::upsert(
        &conn,
        &project::Project {
            key: "work".into(),
            title: "[[ghost-title]]".into(),
            goal: "[[ghost-goal]]".into(),
            state: "[[target]] and `[[ghost-code]]`".into(),
            ..Default::default()
        },
        Some(&["preload-only".to_string()]),
    )
    .expect("project");

    assert_eq!(
        project_edges(&conn),
        vec![(
            "work".to_string(),
            "target".to_string(),
            "memory".to_string()
        )],
        "state is the only parsed field, and preload is not parsed as prose"
    );
    let preload_rot = project::dangling(&conn).unwrap();
    assert_eq!(preload_rot.len(), 1);
    assert_eq!(preload_rot[0].to_key, "preload-only");
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty(),
        "tokens in title, goal or preload create no edge"
    );
}

#[test]
fn a_backticked_token_in_state_creates_no_edge() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    project::upsert(
        &conn,
        &project_fixture("work", "write `[[ghost]]` and `[[prj:ghost]]` to link"),
        None,
    )
    .expect("project");

    assert!(project_edges(&conn).is_empty());
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_measured_incident_delete_leaves_the_project_dangling_not_zero() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    project::upsert(
        &conn,
        &project_fixture("ellmephant", "state names [[target]]"),
        Some(&["ghost-preload".to_string()]),
    )
    .expect("project");
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );

    store::delete(&conn, &Key::new("target").unwrap(), None).expect("delete");
    let dangling = dangling_edges(&conn, &Reader::everything()).unwrap();
    assert_eq!(dangling.len(), 1, "{dangling:?}");
    assert_eq!(dangling[0].from_key, "ellmephant");
    assert_eq!(dangling[0].from_type, Kind::Project);
    assert_eq!(dangling[0].to_key, "target");
    assert_eq!(dangling[0].to_type, Kind::Memory);
    assert_eq!(
        store::stats::compute(&conn, &Reader::everything())
            .unwrap()
            .dangling,
        1
    );
    let grouped = links::dangling(&conn, &Reader::everything()).unwrap();
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].to_key, "target");
    assert_eq!(grouped[0].from_keys, vec!["ellmephant".to_string()]);

    let preload_rot = project::dangling(&conn).unwrap();
    assert_eq!(preload_rot.len(), 1, "preload still reports its own key");
    assert_eq!(preload_rot[0].to_key, "ghost-preload");
}

#[test]
fn backlinks_union_memory_and_project_sources_with_from_type() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    seed(&conn, &embedder, "mem-ref", "see [[target]]");
    project::upsert(&conn, &project_fixture("proj-ref", "see [[target]]"), None).expect("project");
    project::upsert(
        &conn,
        &project_fixture("proj-code", "see `[[target]]`"),
        None,
    )
    .expect("project code");

    let rows = backlinks(&conn, "target", &Reader::everything()).unwrap();
    let found: Vec<(&str, Kind)> = rows.iter().map(|b| (b.key.as_str(), b.from_type)).collect();
    assert_eq!(
        found,
        vec![("mem-ref", Kind::Memory), ("proj-ref", Kind::Project)]
    );

    let wire = ellmephant::wire::links::backlinks_to_wire_json(&rows).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(
        value["cols"],
        serde_json::json!(["key", "title", "from_type"])
    );
    assert_eq!(
        value["backlinks"][1],
        serde_json::json!(["proj-ref", "proj-ref", "project"])
    );
}

#[test]
fn a_project_and_memory_sharing_a_name_are_distinct_backlink_sources() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    seed(&conn, &embedder, "shared", "see [[target]]");
    project::upsert(&conn, &project_fixture("shared", "see [[target]]"), None).expect("project");

    let rows = backlinks(&conn, "target", &Reader::everything()).unwrap();
    let found: Vec<(&str, Kind)> = rows.iter().map(|b| (b.key.as_str(), b.from_type)).collect();
    assert_eq!(
        found,
        vec![("shared", Kind::Memory), ("shared", Kind::Project)],
        "the same name from two tables is two distinct sources"
    );
}

#[test]
fn private_targets_hide_project_backlinks_and_withhold_from_public_projects() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES
           ('stet', 'self', (SELECT id FROM pen WHERE name = 'estate')),
           ('james', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
        [],
    )
    .unwrap();
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(Key::new("secret").unwrap()),
            title: Some("Secret".into()),
            body: Some("private facts".into()),
            acted_by: Some(Pen::new("stet").unwrap()),
            asserted_by: Some(Pen::new("stet").unwrap()),
            private: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    project::upsert(
        &conn,
        &project_fixture("p", "names [[secret]] and [[gone]]"),
        None,
    )
    .unwrap();

    let james = Reader::pen(&Pen::new("james").unwrap());
    assert!(
        backlinks(&conn, "secret", &james).unwrap().is_empty(),
        "a private memory's backlinks list is hidden from another reader"
    );
    let visible = backlinks(&conn, "secret", &Reader::everything()).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].from_type, Kind::Project);

    let audit = links::audit(&conn, &Reader::everything()).unwrap();
    assert!(
        audit
            .withheld
            .as_ref()
            .unwrap()
            .iter()
            .any(|e| e.from_key == "p" && e.from_type == Kind::Project && e.to_key == "secret"),
        "a visible project naming a private memory is withheld, not healthy: {:?}",
        audit.withheld
    );
    let anonymous = links::audit(&conn, &Reader::anonymous()).unwrap();
    assert!(anonymous.dangling.iter().any(|e| e.to_key == "gone"));
}

#[test]
fn rename_rewrites_project_state_edges_but_not_code_or_project_markers() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "old", "the memory");
    seed(&conn, &embedder, "ref", "see [[old]] and `[[old]]`");
    project::upsert(&conn, &project_fixture("old", ""), None).expect("project old");
    project::upsert(
        &conn,
        &project_fixture("p", "use [[old]], `[[old]]`, and [[prj:old]]"),
        None,
    )
    .expect("project p");

    let out = rename(&conn, &Key::new("old").unwrap(), &Key::new("new").unwrap()).expect("rename");
    assert_eq!(out.bodies, 1);
    assert_eq!(out.projects, 1);
    assert_eq!(
        project::get(&conn, "p").unwrap().unwrap().state,
        "use [[new]], `[[old]]`, and [[prj:old]]"
    );
    assert_eq!(
        project_edges(&conn),
        vec![
            ("p".to_string(), "new".to_string(), "memory".to_string()),
            ("p".to_string(), "old".to_string(), "project".to_string()),
        ],
        "the memory target moves; the project marker stays pointed at project old"
    );
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn merge_rewrites_project_state_and_repoints_its_memory_edges() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "old", "deleted");
    seed(&conn, &embedder, "new", "survivor");
    project::upsert(&conn, &project_fixture("old", ""), None).expect("project old");
    project::upsert(
        &conn,
        &project_fixture("p", "use [[old]], `[[old]]`, and [[prj:old]]"),
        None,
    )
    .expect("project p");

    let out = merge_into(
        &conn,
        &Key::new("old").unwrap(),
        &Key::new("new").unwrap(),
        None,
    )
    .expect("merge");
    assert_eq!(out.projects, 1);
    assert_eq!(
        project::get(&conn, "p").unwrap().unwrap().state,
        "use [[new]], `[[old]]`, and [[prj:old]]"
    );
    let edges = project_edges(&conn);
    assert!(
        edges.contains(&("p".to_string(), "new".to_string(), "memory".to_string())),
        "{edges:?}"
    );
    assert!(
        !edges.contains(&("p".to_string(), "old".to_string(), "memory".to_string())),
        "the old memory edge was replaced, not left behind: {edges:?}"
    );
    assert!(
        edges.contains(&("p".to_string(), "old".to_string(), "project".to_string())),
        "{edges:?}"
    );
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn reparse_rebuilds_project_edges_and_drops_corruption_and_orphans() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    project::upsert(
        &conn,
        &project_fixture("p", "see [[target]] and `[[ghost]]`"),
        None,
    )
    .expect("project");

    conn.execute("DELETE FROM project_link", []).unwrap();
    conn.execute(
        "INSERT INTO project_link (project_key, to_key, to_type, rel)
         VALUES ('p', 'ghost', 'memory', 'see'), ('gone', 'ghost', 'memory', 'see')",
        [],
    )
    .unwrap();
    assert_eq!(
        dangling_edges(&conn, &Reader::everything()).unwrap().len(),
        1
    );

    let rows = reparse(&conn).expect("reparse");
    assert_eq!(rows, 2, "one memory row and one project row are parsed");
    assert_eq!(
        project_edges(&conn),
        vec![("p".to_string(), "target".to_string(), "memory".to_string())],
        "the corrupt edge and the orphan source are gone; the code-span token is no edge"
    );
    assert!(
        dangling_edges(&conn, &Reader::everything())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn deleting_a_project_removes_its_outgoing_edges() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, "target", "the target");
    project::upsert(&conn, &project_fixture("p", "see [[target]]"), None).expect("project");
    assert_eq!(project_edges(&conn).len(), 1);

    conn.execute("DELETE FROM project WHERE key = 'p'", [])
        .unwrap();
    assert!(
        project_edges(&conn).is_empty(),
        "a deleted project leaves no orphan source edges"
    );
}
