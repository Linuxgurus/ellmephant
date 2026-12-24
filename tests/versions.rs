use ellmephant::names::{Key, Pen};
mod common;

use common::{count, temp_store};
use ellmephant::embed::HashEmbedder;
use ellmephant::store::{self, Memory, Patch};
use ellmephant::{Result, db};

const DIM: usize = 8;

fn memory(key: &str, title: &str, body: &str) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key).unwrap(),
        title: title.into(),
        body: body.into(),
        ..Default::default()
    }
}

#[test]
fn a_document_change_snapshots_the_state_it_replaces() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(
        &conn,
        &embedder,
        &memory("v1", "First", "the original body"),
    )?;
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 0);

    common::add_now(
        &conn,
        &embedder,
        &memory("v1", "First", "the corrected body"),
    )?;
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 1);
    let hist = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "v1")?;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].n, 1);
    assert_eq!(hist[0].encoding, "json");
    assert!(hist[0].bytes > 0, "a version reports its size");
    let old = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "v1", 1)?
        .expect("version 1");
    assert_eq!(old["body"], "the original body");
    assert_eq!(
        store::get(&conn, "v1")?.expect("live row").body,
        "the corrected body"
    );

    let patch = Patch {
        keep_until: None,
        key: Some(TryInto::<ellmephant::names::Key>::try_into("v1").unwrap()),
        tags: Some(vec!["filed".into()]),
        ..Default::default()
    };
    common::merge_now(&conn, &embedder, &patch)?;
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 1);

    common::add_now(
        &conn,
        &embedder,
        &memory("v1", "First", "the second correction"),
    )?;
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 2);
    let v2 = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "v1", 2)?
        .expect("version 2");
    assert_eq!(v2["body"], "the corrected body");

    assert_eq!(v2["key"], "v1");
    assert_eq!(v2["title"], "First");
    assert!(v2["tags"].is_array());
    assert!(v2["created"].as_str().is_some());

    assert!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "v1", 99)?.is_none()
    );
    assert!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "no-such-key")?
            .is_empty()
    );
    Ok(())
}

#[test]
fn history_survives_a_delete_so_erasure_is_a_policy() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("gone", "Title", "first"))?;
    common::add_now(&conn, &embedder, &memory("gone", "Title", "second"))?;
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 1);

    assert!(store::delete(&conn, &Key::new("gone").unwrap(), None)?);
    assert_eq!(count(&conn, "SELECT count(*) FROM memory"), 0);

    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 2);
    let v = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "gone", 1)?
        .expect("still there");
    assert_eq!(v["body"], "first");
    let last = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "gone", 2)?
        .expect("the deleted state");
    assert_eq!(last["body"], "second");

    assert_eq!(
        store::version::erase(&conn, ellmephant::store::links::Kind::Memory, "gone")?,
        2
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 0);
    assert_eq!(
        store::version::erase(&conn, ellmephant::store::links::Kind::Memory, "gone")?,
        0,
        "erasing twice is a no-op"
    );
    Ok(())
}

#[test]
fn the_index_finds_history_whose_row_is_gone() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("kept", "Kept", "first"))?;
    common::add_now(&conn, &embedder, &memory("kept", "Kept", "second"))?;
    common::add_now(&conn, &embedder, &memory("gone", "Gone", "first"))?;
    common::add_now(&conn, &embedder, &memory("gone", "Gone", "second"))?;
    assert!(store::delete(&conn, &Key::new("gone").unwrap(), None)?);

    let idx = store::version::index(&conn, ellmephant::store::links::Kind::Memory)?;
    assert_eq!(idx.len(), 2, "two keys hold history");

    let gone = idx.iter().find(|i| i.key == "gone").expect("orphan listed");
    assert!(
        gone.orphan,
        "its row is gone, so the history is the only copy"
    );
    assert_eq!(gone.versions, 2, "the edit AND the delete's own snapshot");
    assert_eq!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "gone", 1)?
            .expect("version 1")["body"],
        "first"
    );

    let kept = idx
        .iter()
        .find(|i| i.key == "kept")
        .expect("live key listed");
    assert!(!kept.orphan);
    Ok(())
}

#[test]
fn a_version_carries_why_the_change_was_made() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("noted", "Noted", "first"))?;
    let why = "SPEC §7 changed: the old wording promised a guarantee the store does not make";
    let patch = Patch {
        keep_until: None,
        key: Some(TryInto::<ellmephant::names::Key>::try_into("noted").unwrap()),
        body: Some("second".into()),
        version_note: Some(why.into()),
        ..Default::default()
    };
    common::merge_now(&conn, &embedder, &patch)?;

    let hist = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "noted")?;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].note.as_deref(), Some(why));

    let note_only = Patch {
        keep_until: None,
        key: Some(TryInto::<ellmephant::names::Key>::try_into("noted").unwrap()),
        version_note: Some("a note with nothing to version".into()),
        ..Default::default()
    };
    common::merge_now(&conn, &embedder, &note_only)?;
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "noted")?.len(),
        1
    );
    Ok(())
}

fn register_pen(conn: &rusqlite::Connection, name: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
        rusqlite::params![name],
    )
    .expect("seed pen");
}

#[test]
fn retention_keeps_the_newest_n_and_drops_the_old_rows() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("keep", "Kept", "firstword"))?;
    for body in [
        "secondword",
        "thirdword",
        "fourthword",
        "fifthword",
        "sixthword",
    ] {
        common::add_now(&conn, &embedder, &memory("keep", "Kept", body))?;
    }
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 5);

    let report = store::version::erase_older_than(&conn, 3, None)?;
    assert_eq!(report.keep, 3);
    assert_eq!(report.keys_pruned, 1);
    assert_eq!(report.versions_erased, 2);
    assert_eq!(report.versions_remaining, 3);
    assert!(report.bytes_erased > 0, "the report says how much went");
    assert!(report.refused.is_empty());

    let hist = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "keep")?;
    assert_eq!(hist.iter().map(|v| v.n).collect::<Vec<_>>(), vec![3, 4, 5]);
    assert!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "keep", 1)?.is_none()
    );
    assert!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "keep", 2)?.is_none()
    );
    assert_eq!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "keep", 5)?
            .expect("newest")["body"],
        "fifthword"
    );
    assert!(
        store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "firstword",
            10
        )?
        .is_empty(),
        "the dropped version left the history index"
    );
    assert!(
        !store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "fourthword",
            10
        )?
        .is_empty(),
        "the retained version is still searchable"
    );
    Ok(())
}

#[test]
fn retention_refuses_to_drop_keep_zero_or_the_last_state() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("gone", "Gone", "one"))?;
    common::add_now(&conn, &embedder, &memory("gone", "Gone", "two"))?;
    common::add_now(&conn, &embedder, &memory("gone", "Gone", "three"))?;
    assert!(store::delete(&conn, &Key::new("gone").unwrap(), None)?);
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 3);

    let err = store::version::erase_older_than(&conn, 0, None).unwrap_err();
    assert!(err.to_string().contains("at least 1"), "{err}");
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 3);

    let report = store::version::erase_older_than(&conn, 1, None)?;
    assert_eq!(report.keys_pruned, 1);
    assert_eq!(report.versions_erased, 2);
    assert_eq!(report.versions_remaining, 1);
    let hist = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "gone")?;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].n, 3, "the newest state of the orphan is kept");
    assert_eq!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "gone", 3)?
            .expect("newest")["body"],
        "three"
    );
    Ok(())
}

#[test]
fn retention_applies_row_ownership_while_orphans_remain_prunable() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    register_pen(&conn, "stet");
    register_pen(&conn, "cline");

    let mut owned = memory("owned", "Owned", "v1");
    owned.asserted_by = Some(Pen::new("stet").unwrap());
    common::add_now(&conn, &embedder, &owned)?;
    for body in ["v2", "v3", "v4"] {
        let patch = Patch {
            key: Some(Key::new("owned").unwrap()),
            body: Some(body.into()),
            acted_by: Some(Pen::new("stet").unwrap()),
            ..Default::default()
        };
        common::merge_now(&conn, &embedder, &patch)?;
    }
    common::add_now(&conn, &embedder, &memory("orphan", "Orphan", "o1"))?;
    for body in ["o2", "o3", "o4"] {
        common::add_now(&conn, &embedder, &memory("orphan", "Orphan", body))?;
    }
    assert!(store::delete(&conn, &Key::new("orphan").unwrap(), None)?);

    let cline = Pen::new("cline").unwrap();
    let report = store::version::erase_older_than(&conn, 1, Some(&cline))?;
    assert_eq!(report.keys_pruned, 1, "only the orphan row is pruned");
    assert_eq!(report.refused.len(), 1);
    assert_eq!(report.refused[0].key, "owned");
    assert_eq!(report.refused[0].owner.as_deref(), Some("stet"));
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "owned")?.len(),
        3,
        "the refused live row keeps every version"
    );
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "orphan")?.len(),
        1,
        "an orphan keeps its newest state"
    );

    let stet = Pen::new("stet").unwrap();
    let report = store::version::erase_older_than(&conn, 1, Some(&stet))?;
    assert_eq!(report.keys_pruned, 1);
    assert_eq!(report.versions_erased, 2);
    assert!(report.refused.is_empty());
    let hist = store::version::history(&conn, ellmephant::store::links::Kind::Memory, "owned")?;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].n, 3, "newest version of the live row is kept");
    Ok(())
}

#[test]
fn retention_honours_a_protected_lease() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);
    register_pen(&conn, "stet");
    let stet = Pen::new("stet").unwrap();

    let mut vault = memory("vault", "Vault", "v1");
    vault.asserted_by = Some(stet.clone());
    vault.tags = vec![store::PROTECTED.to_string()];
    common::add_now(&conn, &embedder, &vault)?;
    store::claim::acquire(&conn, "vault", &stet, None).expect("lease");
    for body in ["v2", "v3", "v4"] {
        let patch = Patch {
            key: Some(Key::new("vault").unwrap()),
            body: Some(body.into()),
            acted_by: Some(stet.clone()),
            ..Default::default()
        };
        common::merge_now(&conn, &embedder, &patch)?;
    }
    store::claim::release(&conn, "vault", &stet).expect("release");

    let report = store::version::erase_older_than(&conn, 1, Some(&stet))?;
    assert_eq!(report.keys_pruned, 0);
    assert_eq!(report.refused.len(), 1);
    assert!(report.refused[0].reason.contains("PROTECTED"));
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "vault")?.len(),
        3
    );

    store::claim::acquire(&conn, "vault", &stet, None).expect("lease");
    let report = store::version::erase_older_than(&conn, 1, Some(&stet))?;
    assert_eq!(report.keys_pruned, 1);
    assert_eq!(report.versions_erased, 2);
    assert!(report.refused.is_empty());
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "vault")?.len(),
        1
    );
    Ok(())
}

#[test]
fn the_policy_sweep_keeps_the_newest_window_and_cleans_history_fts() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let embedder = HashEmbedder::new(DIM);

    common::add_now(&conn, &embedder, &memory("live", "Live", "liveword0"))?;
    for i in 1..=4 {
        common::add_now(
            &conn,
            &embedder,
            &memory("live", "Live", &format!("liveword{i}")),
        )?;
    }
    common::add_now(&conn, &embedder, &memory("orphan", "Orphan", "orphanword0"))?;
    for i in 1..=3 {
        common::add_now(
            &conn,
            &embedder,
            &memory("orphan", "Orphan", &format!("orphanword{i}")),
        )?;
    }
    assert!(store::delete(&conn, &Key::new("orphan").unwrap(), None)?);
    assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 8);
    let (fts_before, _) = store::version::fts_count(&conn)?;
    assert_eq!(fts_before, 8);

    let report = store::version::sweep(&conn, 2)?;
    assert_eq!(report.keep, 2);
    assert_eq!(report.keys_pruned, 2);
    assert_eq!(report.versions_erased, 4);
    assert_eq!(report.versions_remaining, 4);
    assert!(report.bytes_erased > 0);
    assert!(report.refused.is_empty());

    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "live")?
            .iter()
            .map(|v| v.n)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(
        store::version::history(&conn, ellmephant::store::links::Kind::Memory, "orphan")?
            .iter()
            .map(|v| v.n)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "live", 1)?.is_none()
    );
    assert!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "orphan", 1)?.is_none()
    );
    assert_eq!(
        store::version::read(&conn, ellmephant::store::links::Kind::Memory, "orphan", 4)?
            .expect("newest orphan")["body"],
        "orphanword3"
    );
    assert!(
        store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "liveword0",
            10
        )?
        .is_empty(),
        "the dropped version left the history word index"
    );
    assert!(
        store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "orphanword0",
            10
        )?
        .is_empty(),
        "the dropped orphan version left the history word index"
    );
    assert!(
        !store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "liveword3",
            10
        )?
        .is_empty()
    );
    assert!(
        !store::version::search(
            &conn,
            ellmephant::store::links::Kind::Memory,
            "orphanword3",
            10
        )?
        .is_empty()
    );
    let (fts_after, fts_bytes_after) = store::version::fts_count(&conn)?;
    assert_eq!(fts_after, 4, "history_fts follows memory_version exactly");
    assert!(fts_bytes_after > 0);

    let stats = store::stats::compute(&conn, &store::audience::Reader::everything())?;
    assert_eq!(stats.versions, 2, "live key retains its policy window");
    assert!(stats.version_bytes > 0);
    assert_eq!(stats.version_fts_rows, 4);
    assert_eq!(stats.version_fts_bytes, fts_bytes_after);
    let health = store::health::compute_seen(&conn, &store::audience::Reader::everything())?;
    assert_eq!(health.versions, 2);
    assert_eq!(health.version_bytes, stats.version_bytes);
    Ok(())
}

#[test]
fn sweep_refuses_keep_zero() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let err = store::version::sweep(&conn, 0).unwrap_err();
    assert!(err.to_string().contains("at least 1"), "{err}");
    Ok(())
}

#[test]
fn reopening_applies_the_configured_history_policy() -> Result<()> {
    let (_dir, paths) = temp_store();
    {
        let conn = db::open(&paths).expect("open");
        let embedder = HashEmbedder::new(DIM);
        common::add_now(&conn, &embedder, &memory("row", "Row", "word0"))?;
        for i in 1..=5 {
            common::add_now(&conn, &embedder, &memory("row", "Row", &format!("word{i}")))?;
        }
        assert_eq!(count(&conn, "SELECT count(*) FROM memory_version"), 5);
    }
    let conn = db::open(&paths).expect("reopen");
    assert_eq!(
        count(&conn, "SELECT count(*) FROM memory_version"),
        ellmephant::config::DEFAULT_HISTORY_KEEP as i64,
        "open sweeps to the configured keep-N"
    );
    assert_eq!(
        store::version::search(&conn, ellmephant::store::links::Kind::Memory, "word0", 10)?.len(),
        0,
        "retired versions leave the history index on open"
    );
    let newest = store::version::read(&conn, ellmephant::store::links::Kind::Memory, "row", 5)?
        .expect("newest kept");
    assert_eq!(newest["body"], "word4");
    assert_eq!(
        store::version::search(&conn, ellmephant::store::links::Kind::Memory, "word4", 10)?.len(),
        1,
        "the retained window is still searchable"
    );
    Ok(())
}
