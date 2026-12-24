use ellmephant::Result;
use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::names::{Audience, Key, Pen};
use ellmephant::store::audience::Reader;
use ellmephant::store::{self, Patch};

fn pen(name: &str) -> Pen {
    Pen::new(name).unwrap()
}

fn key(name: &str) -> Key {
    Key::new(name).unwrap()
}

fn merge(
    conn: &rusqlite::Connection,
    key_name: &str,
    author: &str,
    body: &str,
    private: bool,
) -> Result<store::MergeOutcome> {
    store::merge(
        conn,
        &Patch {
            keep_until: None,
            key: Some(key(key_name)),
            title: Some(key_name.into()),
            body: Some(body.into()),
            acted_by: Some(pen(author)),
            asserted_by: Some(pen(author)),
            private: Some(private),
            ..Default::default()
        },
    )
}

fn merge_audience(
    conn: &rusqlite::Connection,
    key_name: &str,
    author: &str,
    body: &str,
    audience: &str,
) -> Result<store::MergeOutcome> {
    store::merge(
        conn,
        &Patch {
            keep_until: None,
            key: Some(key(key_name)),
            title: Some(key_name.into()),
            body: Some(body.into()),
            acted_by: Some(pen(author)),
            asserted_by: Some(pen(author)),
            audience: Some(Audience::new(audience).unwrap()),
            ..Default::default()
        },
    )
}

fn open(dir: &std::path::Path) -> rusqlite::Connection {
    let conn = db::open(&Paths::from_root(dir)).unwrap();
    conn.execute_batch(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES ('james', 'self');
         INSERT OR IGNORE INTO pen (name, kind) VALUES ('stet', 'self');",
    )
    .expect("seed pens");
    conn
}

fn tree(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES ('estate', 'self');
         INSERT OR IGNORE INTO pen (name, kind) VALUES ('james', 'self');
         INSERT OR IGNORE INTO pen (name, kind) VALUES ('stet', 'self');
         UPDATE pen SET parent_id = (SELECT id FROM pen WHERE name = 'estate') WHERE name = 'james';
         UPDATE pen SET parent_id = (SELECT id FROM pen WHERE name = 'james') WHERE name = 'stet';",
    )
    .expect("pen tree");
}

#[test]
fn a_public_note_may_not_name_a_private_one() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    merge(&conn, "stets-note", "stet", "private facts", true)?;
    let err = merge(&conn, "points-at-it", "james", "see [[stets-note]]", false).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("allusion rule"), "{text}");
    assert!(text.contains("stets-note"), "{text}");
    assert!(
        text.contains("public") && text.contains("pen:stet"),
        "{text}"
    );
    assert!(store::get(&conn, "points-at-it")?.is_none());
    Ok(())
}

#[test]
fn a_private_note_may_name_public_and_its_own_but_not_another_pens_private() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    merge(&conn, "open-note", "james", "public facts", false)?;
    merge(&conn, "stets-note", "stet", "stet private", true)?;
    merge(&conn, "james-note", "james", "james private", true)?;
    merge(
        &conn,
        "stets-ok",
        "stet",
        "see [[open-note]] and [[stets-note]]",
        true,
    )?;
    let err = merge(&conn, "stets-cross", "stet", "see [[james-note]]", true).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("allusion rule"), "{text}");
    assert!(text.contains("james-note"), "{text}");
    assert!(text.contains("pen:james"), "{text}");
    assert!(store::get(&conn, "stets-cross")?.is_none());
    Ok(())
}

#[test]
fn subtree_audiences_obey_the_subset_rule() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    tree(&conn);
    merge_audience(
        &conn,
        "branch-note",
        "james",
        "for the branch",
        "subtree:james",
    )?;
    merge_audience(
        &conn,
        "stets-branch-ref",
        "stet",
        "see [[branch-note]]",
        "pen:stet",
    )?;
    let err = merge(
        &conn,
        "public-branch-ref",
        "james",
        "see [[branch-note]]",
        false,
    )
    .unwrap_err();
    assert!(err.to_string().contains("branch-note"), "{err}");
    merge_audience(&conn, "stets-only", "stet", "for stet only", "pen:stet")?;
    let err = merge_audience(
        &conn,
        "james-ref-stets-only",
        "james",
        "see [[stets-only]]",
        "subtree:james",
    )
    .unwrap_err();
    assert!(err.to_string().contains("stets-only"), "{err}");
    assert!(store::get(&conn, "james-ref-stets-only")?.is_none());
    Ok(())
}

#[test]
fn legacy_withheld_rows_remain_writable_and_are_repairable() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    merge(&conn, "open-note", "james", "public facts", false)?;
    merge(
        &conn,
        "legacy-ref",
        "james",
        "see [[later]], `[[later]]`, and [[open-note]]",
        false,
    )?;
    merge(&conn, "later", "stet", "now private", true)?;
    merge(&conn, "later2", "stet", "another private", true)?;

    let maintenance = Reader::everything();
    let audit = store::links::audit(&conn, &maintenance)?;
    assert_eq!(
        audit.withheld.as_ref().unwrap().len(),
        1,
        "a public body naming a private key is withheld: {audit:?}"
    );
    let james = Reader::pen(&pen("james"));
    assert!(
        store::links::audit(&conn, &james)?.withheld.is_none(),
        "withheld is maintenance-only"
    );

    store::merge(
        &conn,
        &Patch {
            keep_until: None,
            key: Some(key("legacy-ref")),
            title: Some("renamed title".into()),
            acted_by: Some(pen("james")),
            asserted_by: Some(pen("james")),
            ..Default::default()
        },
    )?;

    let err = store::merge(
        &conn,
        &Patch {
            keep_until: None,
            key: Some(key("legacy-ref")),
            body: Some("see [[later]], [[later2]], and [[open-note]]".into()),
            acted_by: Some(pen("james")),
            asserted_by: Some(pen("james")),
            ..Default::default()
        },
    )
    .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("later2"), "{text}");
    assert!(
        !text.contains("`later`"),
        "the grandfathered edge is not the new refusal: {text}"
    );

    let repaired = store::allusion::repair_withheld(&conn)?;
    assert_eq!(repaired.rows, 1);
    assert_eq!(repaired.tokens, 1);
    assert_eq!(repaired.remaining, 0);
    let body = store::get(&conn, "legacy-ref")?.unwrap().body;
    assert!(!body.contains("see [[later]]"), "{body}");
    assert!(body.contains("`[[later]]`"), "code span is inert: {body}");
    assert!(body.contains("[[open-note]]"), "{body}");
    let edges: Vec<String> = conn
        .prepare("SELECT to_key FROM memory_link WHERE from_id = (SELECT id FROM memory WHERE key = 'legacy-ref') ORDER BY to_key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(edges, vec!["open-note".to_string()]);
    assert!(
        store::links::audit(&conn, &maintenance)?
            .withheld
            .unwrap_or_default()
            .is_empty()
    );
    let versions =
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "legacy-ref")?;
    assert!(versions.iter().any(|v| {
        v.note
            .as_deref()
            .is_some_and(|n| n.contains("allusion repair"))
    }));
    for version in &versions {
        let snapshot = store::version::read(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "legacy-ref",
            version.n,
        )?
        .unwrap();
        let old_body = snapshot["body"].as_str().unwrap();
        assert!(
            !old_body.contains("see [[later]]"),
            "historical snapshots must not keep the refused token: {old_body}"
        );
    }
    let again = store::allusion::repair_withheld(&conn)?;
    assert_eq!((again.rows, again.tokens, again.remaining), (0, 0, 0));
    Ok(())
}

fn cli(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_ellmephant"))
        .args(args)
        .env("ELLMEPHANT_HOME", home)
        .output()
        .expect("spawn ellmephant")
}

#[test]
fn cli_doctor_lists_and_repair_removes_withheld_project_tokens() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    merge(&conn, "open-note", "james", "public facts", false)?;
    merge(&conn, "secret-note", "stet", "private facts", true)?;
    store::project::upsert(
        &conn,
        &store::project::Project {
            key: "prj".into(),
            title: "a project".into(),
            state: "see [[open-note]] and [[secret-note]]".into(),
            ..Default::default()
        },
        None,
    )?;
    drop(conn);

    let doctor = cli(dir.path(), &["doctor"]);
    assert!(doctor.status.success(), "{doctor:?}");
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(text.contains("1 withheld"), "{text}");
    assert!(text.contains("ellmephant repair --apply"), "{text}");

    let dry = cli(dir.path(), &["repair"]);
    assert!(dry.status.success(), "{dry:?}");
    let text = String::from_utf8_lossy(&dry.stdout);
    assert!(text.contains("prj -> secret-note (memory)"), "{text}");
    assert!(text.contains("dry run"), "{text}");

    let applied = cli(dir.path(), &["repair", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    let text = String::from_utf8_lossy(&applied.stdout);
    assert!(text.contains("repaired 1 body"), "{text}");
    assert!(text.contains("0 withheld edge(s) remain"), "{text}");

    let conn = db::open(&Paths::from_root(dir.path())).unwrap();
    let project = store::project::get(&conn, "prj")?.unwrap();
    assert!(!project.state.contains("secret-note"), "{}", project.state);
    assert!(project.state.contains("[[open-note]]"), "{}", project.state);
    let project_edges: Vec<String> = conn
        .prepare("SELECT to_key FROM project_link WHERE project_key = 'prj' ORDER BY to_key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(project_edges, vec!["open-note".to_string()]);
    let audit = store::links::audit(&conn, &Reader::everything())?;
    assert!(
        audit.withheld.unwrap_or_default().is_empty(),
        "withheld edges must be gone after project repair"
    );
    let again = store::allusion::repair_withheld(&conn)?;
    assert_eq!((again.rows, again.tokens, again.remaining), (0, 0, 0));
    Ok(())
}

#[test]
fn cli_doctor_lists_withheld_and_repair_applies() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(dir.path());
    merge(&conn, "legacy-ref", "james", "see [[later]]", false)?;
    merge(&conn, "later", "stet", "now private", true)?;
    drop(conn);

    let doctor = cli(dir.path(), &["doctor"]);
    assert!(doctor.status.success(), "{doctor:?}");
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(text.contains("1 withheld"), "{text}");
    assert!(text.contains("ellmephant repair --apply"), "{text}");

    let dry = cli(dir.path(), &["repair"]);
    assert!(dry.status.success(), "{dry:?}");
    let text = String::from_utf8_lossy(&dry.stdout);
    assert!(text.contains("legacy-ref -> later"), "{text}");
    assert!(text.contains("dry run"), "{text}");
    let conn = db::open(&Paths::from_root(dir.path())).unwrap();
    assert!(
        store::get(&conn, "legacy-ref")?
            .unwrap()
            .body
            .contains("[[later]]")
    );

    let applied = cli(dir.path(), &["repair", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    let text = String::from_utf8_lossy(&applied.stdout);
    assert!(text.contains("repaired 1 body"), "{text}");
    assert!(
        !store::get(&conn, "legacy-ref")?
            .unwrap()
            .body
            .contains("[[later]]")
    );
    Ok(())
}
