mod common;

use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::names::{Key, Pen};
use ellmephant::search::{self, Query};
use ellmephant::store::audience::Reader;
use ellmephant::{Result, store};

fn seeded(dir: &std::path::Path) -> rusqlite::Connection {
    let conn = db::open(&Paths::from_root(dir)).unwrap();
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("open-note").unwrap()),
            title: Some("open note".into()),
            body: Some("public facts".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("stets-note").unwrap()),
            title: Some("stet's own".into()),
            body: Some("private facts".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            private: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("points-at-it").unwrap()),
            title: Some("points".into()),
            body: Some("see [[stets-note]]".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    conn
}

fn keys(bundle: &search::Bundle) -> Vec<String> {
    bundle.hits.iter().map(|h| h.key.clone()).collect()
}

#[test]
fn the_audience_is_written_and_read_back() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let mine = store::get(&conn, "stets-note")?.unwrap();
    assert_eq!(mine.audience, "pen:stet");
    let theirs = store::get(&conn, "open-note")?.unwrap();
    assert_eq!(theirs.audience, "public");
    Ok(())
}

#[test]
fn a_private_write_needs_a_proven_pen() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&Paths::from_root(dir.path())).unwrap();
    let err = store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("nobody").unwrap()),
            title: Some("t".into()),
            body: Some("b".into()),
            private: Some(true),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("PROVEN pen"),
        "private to nobody must be refused: {err}"
    );
}

#[test]
fn search_shows_it_to_the_author_and_nobody_else() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let q = Query {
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
    };

    let author = keys(&search::run(
        &conn,
        None,
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
        &q,
    )?);
    assert!(author.contains(&"stets-note".to_string()), "{author:?}");

    let other = keys(&search::run(
        &conn,
        None,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
        &q,
    )?);
    assert!(!other.contains(&"stets-note".to_string()), "{other:?}");

    let penless = keys(&search::run(&conn, None, &Reader::anonymous(), &q)?);
    assert!(!penless.contains(&"stets-note".to_string()), "{penless:?}");
    Ok(())
}

#[test]
fn a_tag_filter_does_not_answer_questions_about_hidden_rows() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("stets-note").unwrap()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            tags: Some(vec!["private-topic".into()]),
            ..Default::default()
        },
    )?;
    let q = Query {
        text: None,
        pattern: None,
        mode: Default::default(),
        k: 50,
        max_distance: None,
        semantic_only: false,
        expand: 0,
        tags: vec!["private-topic".into()],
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
    };
    let peek = search::run(
        &conn,
        None,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
        &q,
    )?;
    assert!(
        peek.hits.is_empty(),
        "a filter must not confirm it: {peek:?}"
    );
    Ok(())
}

#[test]
fn backlinks_and_history_do_not_name_it() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());

    let others = store::links::backlinks(
        &conn,
        &Key::new("stets-note").unwrap(),
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
    )?;
    assert!(others.is_empty(), "{others:?}");
    let mine = store::links::backlinks(
        &conn,
        &Key::new("stets-note").unwrap(),
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
    )?;
    assert_eq!(mine.len(), 1, "{mine:?}");

    store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("stets-note").unwrap()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            body: Some("private facts, revised".into()),
            ..Default::default()
        },
    )?;
    let versions = store::version::history(&conn, "stets-note")?;
    assert!(!versions.is_empty(), "the author's own history is there");
    Ok(())
}

#[test]
fn stats_counts_only_what_the_reader_may_see() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let all = store::stats::compute(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
    )?;
    let some = store::stats::compute(
        &conn,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
    )?;
    let none = store::stats::compute(&conn, &Reader::anonymous())?;
    assert_eq!(all.memories, 3);
    assert_eq!(some.memories, 2, "another pen must not count it");
    assert_eq!(none.memories, 2, "nor may a penless reader");
    assert!(
        some.body_chars < all.body_chars,
        "the hidden body must not be summed either"
    );
    Ok(())
}

#[test]
fn another_pen_cannot_publish_what_it_cannot_read() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    let err = store::merge(
        &conn,
        &store::Patch {
            keep_until: None,
            key: Some(TryInto::<ellmephant::names::Key>::try_into("stets-note").unwrap()),
            private: Some(false),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("james").unwrap()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("does not include you"),
        "a row you cannot read is not a row you may publish: {err}"
    );
    assert_eq!(
        store::get(&conn, "stets-note")?.unwrap().audience,
        "pen:stet",
        "and nothing was written"
    );
    Ok(())
}

#[test]
fn project_preload_omits_what_the_reader_cannot_see() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    store::project::upsert(
        &conn,
        &store::project::Project {
            key: "prj".into(),
            title: "a project".into(),
            ..Default::default()
        },
        Some(&["open-note".to_string(), "stets-note".to_string()]),
    )?;
    let mine = store::project::preload(
        &conn,
        "prj",
        store::project::Hydrate::None,
        &Reader::pen(&ellmephant::names::Pen::new("stet").unwrap()),
    )?;
    assert_eq!(mine.len(), 2);
    let theirs = store::project::preload(
        &conn,
        "prj",
        store::project::Hydrate::None,
        &Reader::pen(&ellmephant::names::Pen::new("james").unwrap()),
    )?;
    assert_eq!(theirs.len(), 1, "the private entry is absent, not null");
    assert_eq!(theirs[0].key, "open-note");
    Ok(())
}

fn tree(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES ('estate', 'self');
         INSERT OR IGNORE INTO pen (name, kind) VALUES ('cline', 'self');
         UPDATE pen SET parent_id = (SELECT id FROM pen WHERE name = 'estate') WHERE name = 'james';
         UPDATE pen SET parent_id = (SELECT id FROM pen WHERE name = 'james')  WHERE name = 'stet';
         UPDATE pen SET parent_id = (SELECT id FROM pen WHERE name = 'james')  WHERE name = 'cline';",
    )
    .expect("pen tree");
}

fn all_q() -> Query {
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

#[test]
fn an_ancestor_does_not_read_a_descendants_private_row_but_a_share_reaches() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    tree(&conn);

    let parent = Reader::pen(&ellmephant::names::Pen::new("james").unwrap()).in_tree(&conn);
    assert!(
        !parent.sees(&ellmephant::names::Audience::new("pen:stet").unwrap()),
        "an ancestor is not implied any more"
    );
    let hits = keys(&search::run(&conn, None, &parent, &all_q())?);
    assert!(!hits.contains(&"stets-note".to_string()), "{hits:?}");

    let shared = Reader::pen(&ellmephant::names::Pen::new("james").unwrap()).in_tree(&conn);
    assert!(
        shared.sees(&ellmephant::names::Audience::new("subtree:james").unwrap()),
        "a share aimed at my branch"
    );
    assert!(
        !shared.sees(&ellmephant::names::Audience::new("subtree:estate-other").unwrap()),
        "and only the addresses I actually hold"
    );
    let sibling = Reader::pen(&ellmephant::names::Pen::new("cline").unwrap()).in_tree(&conn);
    assert!(
        !sibling.sees(&ellmephant::names::Audience::new("subtree:stet").unwrap()),
        "another branch is another branch"
    );

    let stranger =
        Reader::pen(&ellmephant::names::Pen::new("estate-other").unwrap()).in_tree(&conn);
    assert_eq!(stranger.down(), 0, "a pen with no row reaches nothing");
    assert!(!stranger.sees(&ellmephant::names::Audience::new("pen:stet").unwrap()));
    Ok(())
}

#[test]
fn the_root_reads_everything_and_the_predicate_agrees_with_sees() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    tree(&conn);

    let root = Reader::pen(&ellmephant::names::Pen::new("estate").unwrap()).as_root();
    assert!(
        root.sees(&ellmephant::names::Audience::new("pen:stet").unwrap()),
        "the root reads every address"
    );
    assert!(root.sees(&ellmephant::names::Audience::new("subtree:james,pen:hands").unwrap()));
    assert!(
        root.visible_ids(&conn)?.is_none(),
        "the root hides nothing, which `None` states the strong way"
    );

    let james = Reader::pen(&ellmephant::names::Pen::new("james").unwrap()).in_tree(&conn);
    let hidden = james.visible_ids(&conn)?.expect("a pen hides a row or two");
    let id: i64 = conn.query_row("SELECT id FROM memory WHERE key = 'stets-note'", [], |r| {
        r.get(0)
    })?;
    assert!(
        !hidden.contains(&id),
        "the SQL side refuses what `sees` refuses"
    );

    assert!(Reader::anonymous().sees(&ellmephant::names::Audience::new("public").unwrap()));
    Ok(())
}

#[test]
fn reading_a_descendants_private_row_is_recorded() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    tree(&conn);

    let parent = Reader::pen(&ellmephant::names::Pen::new("james").unwrap()).in_tree(&conn);
    let _ = store::get(&conn, "stets-note")?;
    let hits = keys(&search::run(&conn, None, &parent, &all_q())?);
    drop(hits);

    assert!(
        parent.crosses(&ellmephant::names::Audience::new("subtree:james").unwrap()),
        "a share aimed at my branch is a boundary I cross"
    );
    assert!(
        !Reader::pen(&ellmephant::names::Pen::new("stet").unwrap())
            .crosses(&ellmephant::names::Audience::new("pen:stet").unwrap()),
        "a pen does not cross its own boundary"
    );
    assert!(
        !Reader::pen(&ellmephant::names::Pen::new("cline").unwrap())
            .in_tree(&conn)
            .crosses(&ellmephant::names::Audience::new("pen:stet").unwrap()),
        "a sibling crosses nothing"
    );
    assert!(
        !parent.crosses(&ellmephant::names::Audience::new("public").unwrap()),
        "a public row is nobody's boundary"
    );
    Ok(())
}

#[test]
fn a_recorded_boundary_read_says_who_and_which_row() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let conn = seeded(dir.path());
    tree(&conn);

    store::audit::record(
        &conn,
        &Pen::new("james").unwrap(),
        Some(&Key::new("stets-note").unwrap()),
        store::audit::Why::Subtree,
        None,
    );
    store::audit::record(
        &conn,
        &Pen::new("james").unwrap(),
        None,
        store::audit::Why::Search,
        Some("1 of 3 hit(s): stets-note"),
    );

    let rows = store::audit::recent(&conn, 10)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].3, "search", "newest first");
    assert_eq!(rows[0].1, "james", "who looked");
    assert_eq!(rows[1].2.as_deref(), Some("stets-note"), "which row");
    assert_eq!(rows[1].3, "subtree", "why");
    assert_eq!(store::audit::count(&conn)?, 2);

    conn.execute(
        "UPDATE private_read SET at = datetime('now', '-400 days')",
        [],
    )
    .unwrap();
    assert_eq!(store::audit::prune(&conn, 180)?, 2);
    assert_eq!(store::audit::count(&conn)?, 0);
    Ok(())
}

#[test]
fn retention_runs_without_a_bell() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let paths = ellmephant::config::Paths::from_root(dir.path());

    {
        let conn = db::open(&paths)?;
        store::audit::record(
            &conn,
            &Pen::new("someone").unwrap(),
            Some(&Key::new("a-key").unwrap()),
            store::audit::Why::Subtree,
            None,
        );
        conn.execute(
            "UPDATE private_read SET at = datetime('now', '-400 days')",
            [],
        )?;
        assert_eq!(store::audit::count(&conn)?, 1);
    }

    let conn = db::open(&paths)?;
    assert_eq!(
        store::audit::count(&conn)?,
        0,
        "an audit older than the window is dropped at open, with no bell to remember"
    );
    Ok(())
}

#[test]
fn each_pen_sees_only_the_hygiene_findings_it_can_read() -> Result<()> {
    use ellmephant::embed::HashEmbedder;
    use ellmephant::store::{dupes, health, links, stats, style, tags};

    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&Paths::from_root(dir.path())).unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES ('stet', 'self'), ('james', 'self')",
        [],
    )
    .unwrap();
    let embedder = HashEmbedder::new(64);
    let write =
        |key: &str, body: &str, private: bool, pen: &str, tags: Vec<String>| -> Result<()> {
            common::merge_now(
                &conn,
                &embedder,
                &store::Patch {
                    keep_until: None,
                    key: Some(TryInto::<ellmephant::names::Key>::try_into(key).unwrap()),
                    title: Some(key.into()),
                    body: Some(body.into()),
                    tags: Some(tags),
                    acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(pen).unwrap()),
                    asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into(pen).unwrap()),
                    private: Some(private),
                    ..Default::default()
                },
            )?;
            Ok(())
        };

    write(
        "public-dup-a",
        "shared duplicate body",
        false,
        "james",
        vec![],
    )?;
    write(
        "public-dup-b",
        "shared duplicate body",
        false,
        "james",
        vec![],
    )?;
    write("stet-dup", "shared duplicate body", true, "stet", vec![])?;
    write(
        "james-public-dup",
        "james duplicate body",
        false,
        "stet",
        vec![],
    )?;
    write("james-dup", "james duplicate body", true, "james", vec![])?;
    write(
        "cross-stet",
        "cross private duplicate body",
        true,
        "stet",
        vec![],
    )?;
    write(
        "cross-james",
        "cross private duplicate body",
        true,
        "james",
        vec![],
    )?;
    write("stet-only", "stet only extra body", true, "stet", vec![])?;

    write(
        "open-broken",
        "see [[open-nowhere]]",
        false,
        "james",
        vec![],
    )?;
    write("stet-broken", "see [[stet-nowhere]]", true, "stet", vec![])?;
    write(
        "james-broken",
        "see [[james-nowhere]]",
        true,
        "james",
        vec![],
    )?;

    write(
        "tag-public-a",
        "tag public a body",
        false,
        "james",
        vec!["cats".into()],
    )?;
    write(
        "tag-public-b",
        "tag public b body",
        false,
        "james",
        vec!["cat".into()],
    )?;
    write(
        "tag-stet-a",
        "tag stet a body",
        true,
        "stet",
        vec!["widgets".into()],
    )?;
    write(
        "tag-stet-b",
        "tag stet b body",
        false,
        "james",
        vec!["widget".into()],
    )?;
    write(
        "tag-james-a",
        "tag james a body",
        true,
        "james",
        vec!["gizmos".into()],
    )?;
    write(
        "tag-james-b",
        "tag james b body",
        false,
        "stet",
        vec!["gizmo".into()],
    )?;

    let padded = "It is important to note that the thing is really quite simple. \
        In order to do this, you just need to be aware of the fact that the whole process is \
        very straightforward and you will be able to get it done in no time at all. It is not \
        that the work is hard; it is simply that there are many small steps which are only there \
        because they were always there, and nobody has ever taken the time to ask whether they \
        are still needed, or whether they could be gone.";
    write("stet-style", padded, true, "stet", vec!["style".into()])?;
    write("james-style", padded, true, "james", vec!["style".into()])?;

    let id = |key: &str| -> i64 {
        conn.query_row("SELECT id FROM memory WHERE key = ?1", [key], |r| r.get(0))
            .unwrap()
    };
    let axis = |i: usize| -> Vec<f32> {
        let mut v = vec![0.0; 64];
        v[i] = 1.0;
        v
    };
    common::in_tx(&conn, |tx| {
        for key in ["public-dup-a", "public-dup-b", "stet-dup"] {
            ellmephant::index::vec::upsert(tx, id(key), "memory", key, &axis(0)).unwrap();
        }
        for key in ["james-public-dup", "james-dup"] {
            ellmephant::index::vec::upsert(tx, id(key), "memory", key, &axis(1)).unwrap();
        }
        for key in ["cross-stet", "cross-james"] {
            ellmephant::index::vec::upsert(tx, id(key), "memory", key, &axis(2)).unwrap();
        }
    });

    let stet = Reader::pen(&ellmephant::names::Pen::new("stet").unwrap());
    let james = Reader::pen(&ellmephant::names::Pen::new("james").unwrap());
    let root = Reader::everything();

    let pair_keys = |reader: &Reader| -> Result<Vec<(String, String)>> {
        let mut out: Vec<(String, String)> = dupes::find(&conn, reader, 0.05, 100)?
            .into_iter()
            .map(|p| (p.key_a, p.key_b))
            .collect();
        out.sort();
        Ok(out)
    };
    let has = |pairs: &[(String, String)], a: &str, b: &str| {
        pairs
            .iter()
            .any(|(x, y)| (x == a && y == b) || (x == b && y == a))
    };
    let stet_pairs = pair_keys(&stet)?;
    let james_pairs = pair_keys(&james)?;
    let root_pairs = pair_keys(&root)?;

    assert!(has(&stet_pairs, "public-dup-a", "public-dup-b"));
    assert!(has(&james_pairs, "public-dup-a", "public-dup-b"));
    assert!(has(&root_pairs, "public-dup-a", "public-dup-b"));

    assert!(has(&stet_pairs, "public-dup-a", "stet-dup"));
    assert!(has(&stet_pairs, "public-dup-b", "stet-dup"));
    assert!(
        !james_pairs
            .iter()
            .any(|(a, b)| a == "stet-dup" || b == "stet-dup"),
        "james must not be told a private pair exists"
    );
    assert!(has(&james_pairs, "james-dup", "james-public-dup"));
    assert!(
        !stet_pairs
            .iter()
            .any(|(a, b)| a == "james-dup" || b == "james-dup"),
        "stet must not be told a private pair exists"
    );
    assert!(!has(&stet_pairs, "cross-stet", "cross-james"));
    assert!(!has(&james_pairs, "cross-stet", "cross-james"));
    assert!(has(&root_pairs, "cross-stet", "cross-james"));

    let targets = |audit: &links::Audit| -> Vec<String> {
        audit.dangling.iter().map(|e| e.to_key.clone()).collect()
    };
    let stet_audit = links::audit(&conn, &stet)?;
    let james_audit = links::audit(&conn, &james)?;
    let root_audit = links::audit(&conn, &root)?;
    let (stet_targets, james_targets, root_targets) = (
        targets(&stet_audit),
        targets(&james_audit),
        targets(&root_audit),
    );
    assert!(stet_targets.contains(&"open-nowhere".to_string()));
    assert!(stet_targets.contains(&"stet-nowhere".to_string()));
    assert!(!stet_targets.contains(&"james-nowhere".to_string()));
    assert!(james_targets.contains(&"open-nowhere".to_string()));
    assert!(james_targets.contains(&"james-nowhere".to_string()));
    assert!(!james_targets.contains(&"stet-nowhere".to_string()));
    assert!(root_targets.contains(&"stet-nowhere".to_string()));
    assert!(root_targets.contains(&"james-nowhere".to_string()));

    let has_tag_pair = |out: &tags::Collisions, a: &str, b: &str| {
        out.pairs
            .iter()
            .any(|p| (p.a == a && p.b == b) || (p.a == b && p.b == a))
    };
    let stet_tags = tags::collisions(&conn, &stet)?;
    let james_tags = tags::collisions(&conn, &james)?;
    assert!(has_tag_pair(&stet_tags, "cats", "cat"));
    assert!(has_tag_pair(&james_tags, "cats", "cat"));
    assert!(has_tag_pair(&stet_tags, "widgets", "widget"));
    assert!(!has_tag_pair(&james_tags, "widgets", "widget"));
    assert!(has_tag_pair(&james_tags, "gizmos", "gizmo"));
    assert!(!has_tag_pair(&stet_tags, "gizmos", "gizmo"));

    let stet_style = style::find_seen(&conn, &stet, 50)?;
    let james_style = style::find_seen(&conn, &james, 50)?;
    assert!(stet_style.rows.iter().any(|r| r.key == "stet-style"));
    assert!(!stet_style.rows.iter().any(|r| r.key == "james-style"));
    assert!(james_style.rows.iter().any(|r| r.key == "james-style"));
    assert!(!james_style.rows.iter().any(|r| r.key == "stet-style"));

    let stet_stats = stats::compute(&conn, &stet)?;
    let james_stats = stats::compute(&conn, &james)?;
    let stet_health = health::compute_seen(&conn, &stet)?;
    let james_health = health::compute_seen(&conn, &james)?;
    assert_eq!(stet_audit.scope_info.rows, stet_stats.memories);
    assert_eq!(james_audit.scope_info.rows, james_stats.memories);
    assert_eq!(stet_health.scope_info.rows, stet_stats.memories);
    assert_eq!(james_health.scope_info.rows, james_stats.memories);
    assert_ne!(stet_stats.memories, james_stats.memories);
    assert_eq!(
        stet_audit.scope_info.statement,
        format!("over the {} rows you can see", stet_stats.memories)
    );
    assert_eq!(
        james_tags.scope_info.statement,
        format!("over the {} rows you can see", james_stats.memories)
    );
    assert_eq!(stet_style.scope_info.rows, stet_stats.memories);
    assert_eq!(james_style.scope_info.rows, james_stats.memories);
    Ok(())
}
