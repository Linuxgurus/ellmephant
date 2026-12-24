use super::*;
use crate::store::links::Kind;

mod erase_tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("store");
        (dir, conn)
    }

    #[test]
    fn an_orphans_history_is_the_only_copy_until_it_is_erased() {
        let (_dir, conn) = store();
        let mem = crate::store::Memory {
            key: crate::names::Key::new("a-key").unwrap(),
            title: "t".into(),
            body: "the body".into(),
            ..Default::default()
        };
        crate::store::add(&conn, &mem).expect("add");
        crate::store::delete(&conn, &crate::names::Key::new("a-key").unwrap(), None)
            .expect("delete");
        assert_eq!(
            orphan_keys(&conn, Kind::Memory).unwrap(),
            vec!["a-key".to_string()]
        );
        assert!(
            !history(
                &conn,
                Kind::Memory,
                &crate::names::Key::new("a-key").unwrap()
            )
            .unwrap()
            .is_empty()
        );

        let (keys, versions) = erase_orphans(&conn, Kind::Memory).unwrap();
        assert_eq!(keys, 1, "one orphan key");
        assert!(versions >= 1, "and the versions that held the text");
        assert!(
            orphan_keys(&conn, Kind::Memory).unwrap().is_empty(),
            "the pile is gone"
        );
        assert!(
            history(
                &conn,
                Kind::Memory,
                &crate::names::Key::new("a-key").unwrap()
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn a_live_key_is_not_an_orphan() {
        let (_dir, conn) = store();
        let mem = crate::store::Memory {
            key: crate::names::Key::new("still-here").unwrap(),
            title: "t".into(),
            body: "body".into(),
            ..Default::default()
        };
        crate::store::add(&conn, &mem).expect("add");
        assert!(
            orphan_keys(&conn, Kind::Memory).unwrap().is_empty(),
            "a live row is not history"
        );
    }
}

mod history_search_tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("store");
        (dir, conn)
    }

    #[test]
    fn a_deleted_bodys_words_are_findable_and_then_erasable() {
        let (_d, conn) = store();
        let mem = crate::store::Memory {
            key: crate::names::Key::new("a-note").unwrap(),
            title: "t".into(),
            body: "the widget calibration constant is zebracorn".into(),
            ..Default::default()
        };
        crate::store::add(&conn, &mem).expect("add");
        let mut patch = crate::store::Patch {
            key: Some(crate::names::Key::new("a-note").unwrap()),
            body: Some("rewritten, the constant moved".into()),
            ..Default::default()
        };
        crate::store::merge(&conn, &patch).expect("merge");
        crate::store::delete(&conn, &crate::names::Key::new("a-note").unwrap(), None)
            .expect("delete");
        patch.key = None;

        let hits = search(&conn, Kind::Memory, "zebracorn", 10).expect("search");
        assert_eq!(hits.len(), 1, "the old words are found: {hits:?}");
        assert_eq!(hits[0].key, "a-note");
        assert!(
            hits[0].orphan,
            "and the row is gone, so this is the only copy"
        );
        assert!(hits[0].snippet.contains("zebracorn"), "{}", hits[0].snippet);

        assert!(
            crate::index::fts::search(&conn, "zebracorn", 10)
                .expect("live fts")
                .is_empty()
        );

        erase(
            &conn,
            Kind::Memory,
            &crate::names::Key::new("a-note").unwrap(),
        )
        .expect("erase");
        assert!(
            search(&conn, Kind::Memory, "zebracorn", 10)
                .expect("search")
                .is_empty(),
            "after erase the words are gone — the index follows the history"
        );
    }
}

mod history_visibility_tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("store");
        conn.execute_batch(
            "INSERT INTO pen (name, kind) VALUES ('stet','self'), ('cline','self');",
        )
        .expect("pens");
        (dir, conn)
    }

    #[test]
    fn the_audience_is_applied_before_the_cap() {
        let (_d, conn) = store();
        for key in ["secret-a", "secret-b"] {
            let m = crate::store::Memory {
                key: crate::names::Key::new(key).unwrap(),
                title: "private".into(),
                body: "zebracorn appears in a private note".into(),
                audience: crate::names::Audience::new("pen:stet").unwrap(),
                asserted_by: Some(crate::names::Pen::new("stet").unwrap()),
                ..Default::default()
            };
            crate::store::add(&conn, &m).expect("add");
            crate::store::delete(
                &conn,
                &crate::names::Key::new(key).unwrap(),
                Some(&crate::names::Pen::new("stet").unwrap()),
            )
            .expect("delete");
        }
        let public = crate::store::Memory {
            key: crate::names::Key::new("public-c").unwrap(),
            title: "public".into(),
            body: "zebracorn appears in a public note".into(),
            asserted_by: Some(crate::names::Pen::new("stet").unwrap()),
            ..Default::default()
        };
        crate::store::add(&conn, &public).expect("add");
        crate::store::delete(
            &conn,
            &crate::names::Key::new("public-c").unwrap(),
            Some(&crate::names::Pen::new("stet").unwrap()),
        )
        .expect("delete");

        let other = crate::store::audience::Reader::pen(&crate::names::Pen::new("cline").unwrap());
        let hits = search_visible(&conn, Kind::Memory, "zebracorn", 1, |key| {
            other.sees(&class_of(&conn, key))
        })
        .expect("search");
        assert_eq!(
            hits.len(),
            1,
            "the visible row is found, not the private ones"
        );
        assert_eq!(hits[0].key, "public-c");
    }

    fn class_of(conn: &Connection, key: &str) -> crate::names::Audience {
        read_latest(conn, Kind::Memory, key)
            .ok()
            .flatten()
            .and_then(|s| {
                s.get("audience")
                    .and_then(|a| a.as_str())
                    .and_then(|a| crate::names::Audience::new(a).ok())
            })
            .unwrap_or_else(crate::names::Audience::public)
    }

    #[test]
    fn a_one_character_term_is_refused_rather_than_silently_empty() {
        let (_d, conn) = store();
        let err = search(&conn, Kind::Memory, "a", 5).unwrap_err().to_string();
        assert!(err.contains("single character"), "{err}");
    }
}
