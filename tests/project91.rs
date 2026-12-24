use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::{Embedder, HashEmbedder, VecSpec, projection};
use ellmephant::index::vec;
use ellmephant::model::Spec;
use ellmephant::names::{Key, Pen};
use ellmephant::search::Query;
use ellmephant::store::audience::Reader;
use ellmephant::store::links::Kind;
use ellmephant::store::project::{self, Patch};
use ellmephant::store::session::Session;
use ellmephant::store::{self, encode, maintain, stats, version};
use rusqlite::Connection;

const DIM: usize = 64;

fn temp_store() -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    (dir, paths)
}

fn pen(name: &str) -> Pen {
    Pen::new(name).unwrap()
}

fn seed(conn: &Connection, key: &str, title: &str, goal: &str, state: &str) {
    project::merge(
        conn,
        &Patch {
            key: Some(key.to_string()),
            title: Some(title.to_string()),
            goal: Some(goal.to_string()),
            state: Some(state.to_string()),
            acted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .expect("seed project");
}

#[test]
fn a_clobber_is_reversible_through_project_history() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed(
        &conn,
        "twine",
        "Twine",
        "the original goal",
        "the original state",
    );
    project::merge(
        &conn,
        &Patch {
            key: Some("twine".into()),
            state: Some("a blind replacement".into()),
            acted_by: Some(pen("cline")),
            ..Default::default()
        },
    )
    .expect("clobber state");

    let hist = version::history(&conn, Kind::Project, "twine").expect("history");
    assert_eq!(hist.len(), 1, "the replaced document was snapshotted");
    let old = version::read(&conn, Kind::Project, "twine", 1)
        .unwrap()
        .expect("version 1");
    assert_eq!(old["state"], "the original state");
    assert_eq!(old["title"], "Twine");
    assert_eq!(old["goal"], "the original goal");

    project::merge(
        &conn,
        &Patch {
            key: Some("twine".into()),
            title: Some(old["title"].as_str().unwrap().into()),
            goal: Some(old["goal"].as_str().unwrap().into()),
            state: Some(old["state"].as_str().unwrap().into()),
            acted_by: Some(pen("cline")),
            ..Default::default()
        },
    )
    .expect("restore");
    let live = project::get(&conn, "twine").unwrap().unwrap();
    assert_eq!(live.title, "Twine");
    assert_eq!(live.goal, "the original goal");
    assert_eq!(live.state, "the original state");
    assert_eq!(
        version::history(&conn, Kind::Project, "twine")
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_patch_keeps_omitted_prose_and_preload() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    store::add(
        &conn,
        &store::Memory {
            key: Key::new("boot").unwrap(),
            title: "Boot".into(),
            body: "load me".into(),
            ..Default::default()
        },
    )
    .unwrap();
    seed(&conn, "p", "Title", "Goal", "State");
    project::merge(
        &conn,
        &Patch {
            key: Some("p".into()),
            preload: Some(vec!["boot".into()]),
            ..Default::default()
        },
    )
    .unwrap();

    project::merge(
        &conn,
        &Patch {
            key: Some("p".into()),
            state: Some("new state".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let got = project::get(&conn, "p").unwrap().unwrap();
    assert_eq!(got.title, "Title");
    assert_eq!(got.goal, "Goal");
    assert_eq!(got.state, "new state");
    let preload =
        project::preload(&conn, "p", project::Hydrate::None, &Reader::everything()).unwrap();
    assert_eq!(preload.len(), 1);
    assert_eq!(preload[0].key, "boot");
}

#[test]
fn status_owner_tag_and_preload_only_writes_create_no_version_or_queue() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, "p", "Title", "Goal", "State");
    encode::drain(&conn, &embedder, 10).unwrap();
    assert_eq!(encode::pending(&conn).unwrap(), 0);

    for patch in [
        Patch {
            key: Some("p".into()),
            status: Some("active".into()),
            ..Default::default()
        },
        Patch {
            key: Some("p".into()),
            owner: Some(vec!["James".into()]),
            ..Default::default()
        },
        Patch {
            key: Some("p".into()),
            tags: Some(vec!["storage".into()]),
            ..Default::default()
        },
        Patch {
            key: Some("p".into()),
            preload: Some(vec![]),
            ..Default::default()
        },
    ] {
        project::merge(&conn, &patch).unwrap();
    }
    assert_eq!(
        version::history(&conn, Kind::Project, "p").unwrap().len(),
        0,
        "filing is not meaning"
    );
    assert_eq!(encode::pending(&conn).unwrap(), 0);
}

#[test]
fn delete_snapshots_the_final_state_and_erase_destroys_it() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed(&conn, "gone", "Gone", "goal", "first");
    project::merge(
        &conn,
        &Patch {
            key: Some("gone".into()),
            state: Some("the final state it died holding".into()),
            acted_by: Some(pen("stet")),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(project::delete(&conn, "gone", None).unwrap());
    assert!(project::get(&conn, "gone").unwrap().is_none());
    let hist = version::history(&conn, Kind::Project, "gone").unwrap();
    assert_eq!(hist.len(), 2, "one edit and the delete's final snapshot");
    let last = version::read_latest(&conn, Kind::Project, "gone")
        .unwrap()
        .expect("newest");
    assert_eq!(last["state"], "the final state it died holding");
    let idx = version::index(&conn, Kind::Project).unwrap();
    assert_eq!(idx.len(), 1);
    assert!(idx[0].orphan, "the project row is gone");
    assert!(
        !version::search(&conn, Kind::Project, "final", 10)
            .unwrap()
            .is_empty()
    );

    assert_eq!(version::erase(&conn, Kind::Project, "gone").unwrap(), 2);
    assert!(
        version::history(&conn, Kind::Project, "gone")
            .unwrap()
            .is_empty()
    );
    assert!(
        version::read_latest(&conn, Kind::Project, "gone")
            .unwrap()
            .is_none()
    );
    assert!(
        version::search(&conn, Kind::Project, "final", 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn project_embeddings_are_claimed_rendered_and_searched_by_meaning() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(
        &conn,
        "hand-images",
        "Hand camera pipeline",
        "capture frames and publish them",
        "running in the workshop",
    );
    seed(
        &conn,
        "billing",
        "Billing",
        "send invoices every month",
        "quiet",
    );
    let raw: String = conn
        .query_row(
            "SELECT title || goal || state FROM project WHERE key = 'hand-images'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!raw.to_lowercase().contains("images"));

    assert_eq!(encode::drain(&conn, &embedder, 10).unwrap(), 2);
    let got = project::get(&conn, "hand-images").unwrap().unwrap();
    let want = embedder
        .embed_one(&projection::project_document(
            &got.title, &got.goal, &got.state,
        ))
        .unwrap();
    assert_eq!(
        vec::get(&conn, vec::project_id(got.rowid))
            .unwrap()
            .unwrap(),
        want
    );
    assert_eq!(vec::count_of(&conn, "project").unwrap(), 2);
    assert_eq!(vec::count_of(&conn, "memory").unwrap(), 0);
    drop(conn);

    let cfg = Config::default();
    let spec = Spec::from_config(&cfg, &paths);
    let session = Session::open(paths.clone(), cfg, spec)
        .expect("session")
        .with_embedder(Box::new(HashEmbedder::new(DIM)));
    let rows = session
        .project_list(&project::Filter {
            query: Some("hand images".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows[0].key, "hand-images");
    assert!(rows.iter().all(|p| p.key != "billing") || rows[0].key == "hand-images");

    let lexical = session
        .project_list(&project::Filter {
            pattern: Some("invoices".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(lexical.len(), 1);
    assert_eq!(lexical[0].key, "billing");

    let project_hits = session.search_projects("hand images", 10, None).unwrap();
    assert_eq!(project_hits.hits[0].key, "hand-images");
    assert!(
        project_hits
            .hits
            .iter()
            .all(|h| h.key == "hand-images" || h.key == "billing")
    );
    assert_eq!(project_hits.search.unwrap().lexical_candidates, 0);

    let mem = session
        .search(&Query {
            text: Some("hand images".into()),
            k: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(
        mem.hits.iter().all(|h| h.key != "hand-images"),
        "memory search never widens to projects"
    );
}

#[test]
fn reembed_counts_projects_once_and_reports_zero_when_current() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, "a", "A", "goal a", "state a");
    seed(&conn, "b", "B", "goal b", "state b");
    let spec = VecSpec::of(&embedder);
    let first = maintain::reembed(&conn, &spec, "").unwrap();
    assert_eq!(first.projects, 2, "both projects are queued");
    encode::drain(&conn, &embedder, 10).unwrap();
    let second = maintain::reembed(&conn, &spec, "").unwrap();
    assert_eq!(second.projects, 0, "nothing missing on the second run");
}

#[test]
fn stats_report_project_versions_and_vectors() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, "p", "P", "goal", "first");
    project::merge(
        &conn,
        &Patch {
            key: Some("p".into()),
            state: Some("second".into()),
            ..Default::default()
        },
    )
    .unwrap();
    encode::drain(&conn, &embedder, 10).unwrap();
    let s = stats::compute(&conn, &Reader::everything()).unwrap();
    assert_eq!(s.project_versions, 1);
    assert!(s.project_version_bytes > 0);
    assert_eq!(s.project_vectors, 1);
}

#[test]
fn failed_validation_writes_nothing_not_even_a_version_or_queue_row() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed(&conn, "p", "P", "goal", "state");
    let embedder = HashEmbedder::new(DIM);
    encode::drain(&conn, &embedder, 10).unwrap();
    let before = project::get(&conn, "p").unwrap().unwrap();
    let err = project::merge(
        &conn,
        &Patch {
            key: Some("p".into()),
            status: Some("zombie".into()),
            state: Some("should not land".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(format!("{err}").contains("unknown status"));
    let after = project::get(&conn, "p").unwrap().unwrap();
    assert_eq!(after.state, before.state);
    assert_eq!(after.status, before.status);
    assert_eq!(version::count_for(&conn, Kind::Project, "p").unwrap(), 0);
    assert_eq!(encode::pending(&conn).unwrap(), 0);
}

#[test]
fn authorship_is_write_once_and_a_second_pen_moves_only_last_written_by() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed(&conn, "p", "P", "goal", "state");
    let first = project::get(&conn, "p").unwrap().unwrap();
    assert_eq!(first.asserted_by.as_ref().map(|p| p.as_str()), Some("stet"));
    assert_eq!(
        first.last_written_by.as_ref().map(|p| p.as_str()),
        Some("stet")
    );

    project::merge(
        &conn,
        &Patch {
            key: Some("p".into()),
            state: Some("changed deeply enough to matter".into()),
            acted_by: Some(pen("cline")),
            ..Default::default()
        },
    )
    .unwrap();
    let second = project::get(&conn, "p").unwrap().unwrap();
    assert_eq!(
        second.asserted_by.as_ref().map(|p| p.as_str()),
        Some("stet"),
        "asserted_by is write-once"
    );
    assert_eq!(
        second.last_written_by.as_ref().map(|p| p.as_str()),
        Some("cline")
    );
}
