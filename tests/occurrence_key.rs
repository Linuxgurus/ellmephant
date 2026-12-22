mod common;

use common::temp_store;
use ellmephant::db;
use ellmephant::embed::HashEmbedder;
use ellmephant::store;

const DIM: usize = 8;

/// A compact-timestamped handoff/result key is an occurrence wearing a memory's address:
/// refused on CREATE, naming the record shelf and force; a legacy row stays patchable.
#[test]
fn a_compact_timestamped_occurrence_key_is_refused_on_create() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("store");
    let embedder = HashEmbedder::new(DIM);

    let refused = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            key: Some(
                TryInto::<ellmephant::names::Key>::try_into(
                    "handoff-20261117-045620-measure-the-current-head",
                )
                .unwrap(),
            ),
            title: Some("a handoff".into()),
            body: Some("A durable claim about handoffs.".into()),
            ..Default::default()
        },
    );
    let err = format!("{}", refused.unwrap_err());
    assert!(err.contains("record_append("), "{err}");
    assert!(err.contains("force: true"), "{err}");
    assert!(
        store::get(&conn, "handoff-20261117-045620-measure-the-current-head")
            .expect("read")
            .is_none(),
        "a refused write creates nothing"
    );

    // A durable claim about handoffs is NOT an occurrence and is allowed.
    let allowed = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            key: Some(TryInto::<ellmephant::names::Key>::try_into("handoff-memory-spec").unwrap()),
            title: Some("a spec".into()),
            body: Some("A durable claim about the handoff memory spec.".into()),
            ..Default::default()
        },
    );
    assert!(
        allowed.is_ok(),
        "a non-occurrence key is allowed: {:?}",
        allowed.err()
    );
}

#[test]
fn force_writes_a_timestamped_key_and_the_legacy_row_stays_patchable() {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths).expect("store");
    let embedder = HashEmbedder::new(DIM);
    let key = "result-20261220-112311-ellmephant-393";

    let forced = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            asserted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            key: Some(TryInto::<ellmephant::names::Key>::try_into(key).unwrap()),
            title: Some("a legacy result row".into()),
            body: Some("A durable claim that was written with force.".into()),
            force: true,
            ..Default::default()
        },
    );
    assert!(forced.is_ok(), "force must override: {:?}", forced.err());

    let patched = common::merge_now(
        &conn,
        &embedder,
        &store::Patch {
            acted_by: Some(TryInto::<ellmephant::names::Pen>::try_into("stet").unwrap()),
            key: Some(TryInto::<ellmephant::names::Key>::try_into(key).unwrap()),
            body: Some("A durable claim that was written with force, corrected.".into()),
            ..Default::default()
        },
    );
    assert!(
        patched.is_ok(),
        "an existing timestamped row stays patchable without force: {:?}",
        patched.err()
    );
}
