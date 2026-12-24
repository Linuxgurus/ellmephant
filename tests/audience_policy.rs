//! #351: the single audience resolver and the enforced visibility seam.
//!
//! A row-scoped read takes the caller's `Reader` — there is no non-reader convenience wrapper
//! left to forget. The version-snapshot fallback applies to links and project preload too, not
//! only to `memory_get`/history.
use ellmephant::names::{Key, Pen};

use ellmephant::Result;
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::model::Spec;
use ellmephant::store::audience::Reader;
use ellmephant::store::session::Session;
use ellmephant::store::{self, project, visibility};

fn seeded(dir: &std::path::Path) -> rusqlite::Connection {
    let conn = db::open(&Paths::from_root(dir)).unwrap();
    for name in ["stet", "james"] {
        conn.execute(
            "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
            rusqlite::params![name],
        )
        .unwrap();
    }
    for (key, body, private, author) in [
        ("open-note", "public facts", false, "james"),
        ("points-at-it", "see [[stets-note]]", false, "james"),
        ("stets-note", "private facts", true, "stet"),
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
    project::upsert(
        &conn,
        &project::Project {
            key: "prj".into(),
            title: "a project".into(),
            ..Default::default()
        },
        Some(&["open-note".to_string(), "stets-note".to_string()]),
    )
    .unwrap();
    conn
}

#[test]
fn a_deleted_private_row_stays_hidden_on_links_and_preload() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let conn = seeded(dir.path());
    assert!(store::delete(
        &conn,
        &Key::new("stets-note").unwrap(),
        Some(&Pen::new("stet").unwrap())
    )?);
    assert!(store::get(&conn, "stets-note")?.is_none());

    let stet = Reader::pen(&ellmephant::names::Pen::new("stet").unwrap());
    let james = Reader::pen(&ellmephant::names::Pen::new("james").unwrap());
    let resolver = visibility::AudienceResolver::new(&james);
    assert!(
        !resolver.allows(&conn, "stets-note")?,
        "the resolver reads the newest version snapshot for a deleted key"
    );
    assert!(visibility::AudienceResolver::new(&stet).allows(&conn, "stets-note")?);

    let author_backlinks = store::links::backlinks(&conn, "stets-note", &stet)?;
    assert_eq!(author_backlinks.len(), 1, "{author_backlinks:?}");
    assert!(
        store::links::backlinks(&conn, "stets-note", &james)?.is_empty(),
        "deleting the row must not make its backlinks public"
    );

    let mine = project::preload(&conn, "prj", project::Hydrate::None, &stet)?;
    assert_eq!(mine.len(), 2, "{mine:?}");
    assert!(
        mine.iter().any(|r| r.key == "stets-note"),
        "the author still sees the unresolved preload target"
    );
    let theirs = project::preload(&conn, "prj", project::Hydrate::None, &james)?;
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    assert_eq!(theirs[0].key, "open-note");
    Ok(())
}

#[test]
fn the_writer_session_defaults_to_public_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = Paths::from_root(dir.path());
    paths.ensure()?;
    let conn = seeded(dir.path());
    drop(conn);
    let cfg = Config {
        model: "fake-hash-v1".to_string(),
        dim: 8,
        ..Config::default()
    };
    let spec = Spec::from_config(&cfg, &paths);
    let session =
        Session::open(paths.clone(), cfg, spec)?.with_embedder(Box::new(HashEmbedder::new(8)));
    assert_eq!(session.reader(), &Reader::anonymous());
    assert!(
        !session
            .reader()
            .sees(&ellmephant::names::Audience::new("pen:stet").unwrap()),
        "a writer session must not carry an unscoped reader: a missed with_read would leak"
    );
    Ok(())
}
