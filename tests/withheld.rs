//! The canary for #55: a private row is embedded and findable by its author, and absent — not
//! redacted, not dangling, not counted — for every other reader. Probed as (a) the author,
//! (b) another pen, (c) no pen, over every surface that can name a document: hits, counts,
//! backlinks, the dangling audit, and project `preload`. The `withheld` class is probed beside
//! them and is shown to maintenance only.

use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::model::Spec;
use ellmephant::names::{Key, Pen};
use ellmephant::search::{self, Query};
use ellmephant::store::audience::Reader;
use ellmephant::store::session::{Encoder, Session};
use ellmephant::{Result, store};

fn seeded(dir: &std::path::Path) -> rusqlite::Connection {
    let conn = db::open(&Paths::from_root(dir)).unwrap();
    for (key, body, private, author) in [
        ("open-note", "public facts", false, "stet"),
        ("points-at-it", "see [[stets-note]]", false, "james"),
        ("stets-note", "private facts", true, "stet"),
        ("stets-broken", "see [[nowhere]]", true, "stet"),
        ("open-broken", "see [[gone]]", false, "james"),
    ] {
        store::merge(
            &conn,
            &store::Patch {
                keep_until: None,
                key: Some(TryInto::<ellmephant::names::Key>::try_into(key).unwrap()),
                title: Some(key.into()),
                body: Some(body.into()),
                acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(author).unwrap()),
                asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(author).unwrap()),
                private: Some(private),
                ..Default::default()
            },
        )
        .unwrap();
    }
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(Key::new("stets-note").unwrap()),
            title: Some("stets-note".into()),
            body: Some("private facts revised".into()),
            acted_by: Some(Pen::new("stet").unwrap()),
            asserted_by: Some(Pen::new("stet").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store::project::upsert(
        &conn,
        &store::project::Project {
            key: "prj".into(),
            title: "a project".into(),
            ..Default::default()
        },
        Some(&["open-note".to_string(), "stets-note".to_string()]),
    )
    .unwrap();
    conn
}

fn query() -> Query {
    Query {
        text: None,
        pattern: None,
        mode: Default::default(),
        k: 50,
        max_distance: None,
        semantic_only: false,
        expand: 0,
        tags: Vec::new(),
        min_chars: None,
        max_chars: None,
        created_after: None,
        created_before: None,
        updated_after: None,
        updated_before: None,
        key: None,
        key_prefix: false,
        orphans: false,
        untagged: false,
        title: None,
        status: None,
        never_voted: false,
        never_edited: false,
        min_votes: None,
        max_votes: None,
        min_in_links: None,
        max_in_links: None,
        min_out_links: None,
        max_out_links: None,
        in_preload: false,
        min_age_days: None,
        usage: false,
    }
}

fn hits(conn: &rusqlite::Connection, reader: &Reader) -> Vec<String> {
    search::run(conn, None, reader, &query())
        .expect("search")
        .hits
        .into_iter()
        .map(|h| h.key)
        .collect()
}

fn audit(conn: &rusqlite::Connection, reader: &Reader) -> store::links::Audit {
    store::links::audit(conn, reader).expect("audit")
}

fn read_session(dir: &std::path::Path, pen: Option<&str>) -> Session {
    let paths = Paths::from_root(dir);
    let cfg = Config {
        model: "fake-hash-v1".to_string(),
        dim: 8,
        ..Config::default()
    };
    let spec = Spec::from_config(&cfg, &paths);
    let encoder = Encoder::new(spec, cfg.clone());
    encoder.inject(Box::new(HashEmbedder::new(8)));
    let reader = match pen {
        Some(name) => Reader::pen(&Pen::new(name).unwrap()),
        None => Reader::anonymous(),
    };
    Session::read_only_as(&paths, cfg, encoder, reader).expect("read session")
}

fn dangling_targets(a: &store::links::Audit) -> Vec<String> {
    a.dangling.iter().map(|e| e.to_key.clone()).collect()
}

#[test]
fn the_author_sees_it_everywhere() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let stet = Reader::pen(&ellmephant::names::Pen::new("stet").unwrap());

    assert!(hits(&conn, &stet).contains(&"stets-note".to_string()));
    assert_eq!(store::stats::compute(&conn, &stet)?.memories, 5);
    assert_eq!(
        store::links::backlinks(&conn, "stets-note", &stet)?.len(),
        1,
        "the public note that names it is the author's to see"
    );
    let a = audit(&conn, &stet);
    assert!(
        dangling_targets(&a).contains(&"nowhere".to_string()),
        "a private note's own broken link is the author's to repair: {a:?}"
    );
    assert!(
        a.withheld.is_none(),
        "withheld is a maintenance class, not the author's"
    );
    assert_eq!(
        store::project::preload(&conn, "prj", store::project::Hydrate::None, &stet)?.len(),
        2
    );
    let session = read_session(dir.path(), Some("stet"));
    let note = Key::new("stets-note").unwrap();
    assert_eq!(session.versions(&note)?.len(), 1);
    assert_eq!(session.version(&note, 1)?.unwrap().body, "private facts");
    Ok(())
}

#[test]
fn another_pen_sees_absence_on_every_surface() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let james = Reader::pen(&ellmephant::names::Pen::new("james").unwrap());

    assert!(!hits(&conn, &james).contains(&"stets-note".to_string()));
    assert_eq!(
        store::stats::compute(&conn, &james)?.memories,
        3,
        "the private row is not counted, and neither is the private referrer"
    );
    assert!(
        store::links::backlinks(&conn, "stets-note", &james)?.is_empty(),
        "not a name in a backlink list"
    );
    let a = audit(&conn, &james);
    let targets = dangling_targets(&a);
    assert!(
        targets.contains(&"gone".to_string()),
        "a public row's broken link is still reported: {targets:?}"
    );
    assert!(
        !targets.contains(&"nowhere".to_string()),
        "a private referrer's broken link is not an oracle: {targets:?}"
    );
    assert!(
        !a.dangling.iter().any(|e| e.from_key == "stets-broken"),
        "and the private referrer is not named as a source either"
    );
    assert!(
        !targets.contains(&"stets-note".to_string()),
        "a private target is absent, never dangling"
    );
    assert!(
        a.withheld.is_none(),
        "a per-reader report does not show the withheld class at all"
    );
    assert_eq!(
        store::project::preload(&conn, "prj", store::project::Hydrate::None, &james)?.len(),
        1
    );
    let session = read_session(dir.path(), Some("james"));
    let note = Key::new("stets-note").unwrap();
    assert!(session.fetch(&note).is_err());
    assert!(session.versions(&note).is_err());
    assert!(session.version(&note, 1).is_err());
    Ok(())
}

#[test]
fn no_pen_sees_absence_on_every_surface() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let none = Reader::anonymous();

    assert!(!hits(&conn, &none).contains(&"stets-note".to_string()));
    assert_eq!(store::stats::compute(&conn, &none)?.memories, 3);
    assert!(store::links::backlinks(&conn, "stets-note", &none)?.is_empty());
    let a = audit(&conn, &none);
    assert!(!dangling_targets(&a).contains(&"nowhere".to_string()));
    assert!(!dangling_targets(&a).contains(&"stets-note".to_string()));
    assert!(a.withheld.is_none());
    assert_eq!(
        store::project::preload(&conn, "prj", store::project::Hydrate::None, &none)?.len(),
        1
    );
    let session = read_session(dir.path(), None);
    let note = Key::new("stets-note").unwrap();
    assert!(session.fetch(&note).is_err());
    assert!(session.versions(&note).is_err());
    assert!(session.version(&note, 1).is_err());
    Ok(())
}

#[test]
fn maintenance_sees_the_withheld_state_beside_the_dangling_one() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let a = audit(&conn, &Reader::everything());

    let withheld: Vec<(&str, &str)> = a
        .withheld
        .as_ref()
        .expect("maintenance is shown the class")
        .iter()
        .map(|e| (e.from_key.as_str(), e.to_key.as_str()))
        .collect();
    assert_eq!(
        withheld,
        vec![("points-at-it", "stets-note")],
        "a public body naming a private key is neither dangling nor healthy"
    );
    assert!(
        !a.dangling.iter().any(|e| e.to_key == "stets-note"),
        "the same edge is not also a broken one"
    );
    assert_eq!(
        a.withheld.as_ref().map(|w| w.len()),
        Some(1),
        "and no private-to-private edge is withheld"
    );
    Ok(())
}

#[test]
fn the_wire_omits_the_withheld_class_for_a_normal_reader() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());

    let per_reader = ellmephant::wire::links::dangling_to_wire_json(&audit(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
    ))?;
    assert!(
        !per_reader.contains("withheld"),
        "the class is absent, not empty: {per_reader}"
    );
    let maintenance =
        ellmephant::wire::links::dangling_to_wire_json(&audit(&conn, &Reader::everything()))?;
    assert!(maintenance.contains("\"withheld\":"), "{maintenance}");
    assert!(
        maintenance.contains("\"withheld_targets\":1"),
        "{maintenance}"
    );
    assert!(maintenance.contains("\"points-at-it\""), "{maintenance}");
    Ok(())
}
