use ellmephant::names::{Key, Pen};
mod common;

use common::temp_store;
use ellmephant::config::{Config, Paths};
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::model::Spec;
use ellmephant::store::audience::Reader;
use ellmephant::store::session::Session;
use ellmephant::store::{self, Memory, Patch};
use ellmephant::{Error, Result};

const DIM: usize = 64;
const PAST: &str = "2000-01-01 00:00:00";
const FUTURE: &str = "2999-01-01 00:00:00";

fn memory(key: &str, body: &str, keep_until: Option<&str>) -> Memory {
    Memory {
        key: TryInto::<ellmephant::names::Key>::try_into(key.to_string()).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
        audience: TryInto::<ellmephant::names::Audience>::try_into("public").unwrap(),
        keep_until: keep_until.map(str::to_string),
        ..Default::default()
    }
}

fn session(paths: &Paths) -> Session {
    let cfg = Config {
        model: "fake-hash-v1".to_string(),
        dim: DIM,
        ..Config::default()
    };
    let spec = Spec::from_config(&cfg, paths);
    Session::open(paths.clone(), cfg, spec)
        .expect("open session")
        .with_embedder(Box::new(HashEmbedder::new(DIM)))
}

fn seed(conn: &rusqlite::Connection, embedder: &HashEmbedder, mem: &Memory) -> i64 {
    let (id, _) = common::add_now(conn, embedder, mem).expect("add memory");
    id
}

#[test]
fn an_expired_row_is_absent_at_the_instant_not_at_the_sweep() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let embedder = HashEmbedder::new(DIM);

    let doomed = seed(
        &conn,
        &embedder,
        &memory("doomed", "zebracorn secret", Some(PAST)),
    );
    let keeper = seed(
        &conn,
        &embedder,
        &memory("keeper", "zebracorn public", Some(FUTURE)),
    );
    assert!(
        store::get(&conn, "doomed")?.is_some(),
        "the row is still physically present — the filter, not the sweep, hides it"
    );

    let stats = store::stats::compute(&conn, &Reader::everything())?;
    assert_eq!(stats.expired_unswept, 1, "the sweep is behind, visibly");
    assert_eq!(
        stats.expiring_7d, 0,
        "the future deadline is not in the window"
    );

    let reader = Reader::everything();
    let visible = reader
        .visible_ids(&conn)?
        .expect("an expired row makes the set partial");
    assert!(!visible.contains(&doomed), "invisible by meaning");
    assert!(visible.contains(&keeper), "the live row remains");
    assert_eq!(
        reader.scope().count(&conn, "memory", "")?,
        1,
        "counts inherit the filter"
    );

    drop(conn);
    let session = session(&paths);
    assert!(
        matches!(
            session.fetch(&Key::new("doomed").unwrap()),
            Err(Error::NotFound(_))
        ),
        "memory_get answers NotFound"
    );
    assert!(
        session.version(&Key::new("doomed").unwrap(), 1).is_err(),
        "a past version is not a loophole"
    );
    assert_eq!(session.fetch(&Key::new("keeper").unwrap())?.key, "keeper");

    let conn = db::open(&paths)?;
    assert_eq!(
        store::expire::sweep(&conn)?,
        1,
        "the sweep reclaims the row"
    );
    assert!(
        store::get(&conn, "doomed")?.is_none(),
        "gone from the live table"
    );
    assert_eq!(
        store::version::count_for(&conn, ellmephant::store::links::Kind::Memory, "doomed")?,
        0,
        "no version survives"
    );
    let tombstone: i64 = conn.query_row(
        "SELECT count(*) FROM document_vec_deleted WHERE vector_id = ?1",
        [doomed],
        |r| r.get(0),
    )?;
    assert_eq!(tombstone, 0, "no tombstone remembers the key");
    let queued: i64 = conn.query_row(
        "SELECT count(*) FROM encode_queue WHERE keyslug = 'memory:doomed'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(queued, 0, "the queue cannot re-embed it");
    let fts: i64 = conn.query_row(
        "SELECT count(*) FROM memory_fts WHERE memory_fts MATCH '\"zebracorn\"' AND key = 'doomed'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(fts, 0, "the word index does not remember it");
    assert_eq!(
        store::stats::compute(&conn, &Reader::everything())?.expired_unswept,
        0
    );
    Ok(())
}

#[test]
fn the_deadline_rides_in_the_version_and_extending_is_re_asserting() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, &memory("row", "first", Some(FUTURE)));

    store::merge(
        &conn,
        &Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("row").unwrap()),
            body: Some("second".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            keep_until: None,
            ..Default::default()
        },
    )?;
    let latest = store::version::read_latest(&conn, ellmephant::store::links::Kind::Memory, "row")?
        .expect("the replaced state");
    assert_eq!(
        latest["keep_until"].as_str(),
        Some(FUTURE),
        "the version JSON carries the deadline the rewrite replaced"
    );
    assert_eq!(
        store::get(&conn, "row")?
            .expect("live row")
            .keep_until
            .as_deref(),
        Some(FUTURE),
        "an upsert that does not name a deadline keeps it"
    );

    store::merge(
        &conn,
        &Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("row").unwrap()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            keep_until: Some("2999-02-01 00:00:00".into()),
            ..Default::default()
        },
    )?;
    assert_eq!(
        store::get(&conn, "row")?
            .expect("live row")
            .keep_until
            .as_deref(),
        Some("2999-02-01 00:00:00"),
        "extending is re-asserting"
    );

    let bare = store::merge(
        &conn,
        &Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("row").unwrap()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            keep_until: Some("2999-02-02".into()),
            ..Default::default()
        },
    );
    assert!(
        bare.is_err_and(|e| e.to_string().contains("UTC timestamp")),
        "a bare date is refused"
    );
    Ok(())
}

#[test]
fn a_merge_or_fold_takes_the_earlier_deadline() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let embedder = HashEmbedder::new(DIM);

    seed(
        &conn,
        &embedder,
        &memory("short", "line one", Some("2100-01-01 00:00:00")),
    );
    seed(&conn, &embedder, &memory("permanent", "line two", None));

    store::links::merge_into(
        &conn,
        &Key::new("short").unwrap(),
        &Key::new("permanent").unwrap(),
        Some(&Pen::new("stet").unwrap()),
    )?;
    assert_eq!(
        store::get(&conn, "permanent")?
            .expect("survivor")
            .keep_until
            .as_deref(),
        Some("2100-01-01 00:00:00"),
        "absorbing an expiring body cannot launder its promise"
    );
    Ok(())
}

#[test]
fn a_write_after_the_deadline_starts_a_new_row_with_no_history() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let embedder = HashEmbedder::new(DIM);
    seed(&conn, &embedder, &memory("row", "the old text", Some(PAST)));

    store::merge(
        &conn,
        &Patch {
            key: Some(TryInto::<ellmephant::names::Key>::try_into("row").unwrap()),
            title: Some("row".into()),
            body: Some("the new text".into()),
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            ..Default::default()
        },
    )?;

    let live = store::get(&conn, "row")?.expect("the key is reused");
    assert_eq!(live.body, "the new text");
    assert_eq!(
        live.keep_until, None,
        "the new assertion carries no deadline"
    );
    assert_eq!(
        store::version::count_for(&conn, ellmephant::store::links::Kind::Memory, "row")?,
        0,
        "the old row's history was erased with it, not snapshotted"
    );
    Ok(())
}
