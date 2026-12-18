use ellmephant::names::Pen;
mod common;

use common::temp_store;

use ellmephant::store::sudo;

fn tree(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DELETE FROM pen;
         INSERT INTO pen (name, kind) VALUES ('estate', 'self');
         INSERT INTO pen (name, kind, parent_id) VALUES ('james', 'self', (SELECT id FROM pen WHERE name='estate'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name='james'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('cline', 'self', (SELECT id FROM pen WHERE name='james'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('stet/hand', 'self', (SELECT id FROM pen WHERE name='stet'));
         INSERT INTO pen (name, kind, parent_id) VALUES ('stet/hand/finger-1', 'finger', (SELECT id FROM pen WHERE name='stet/hand'));",
    )
    .expect("pen tree");
}

#[test]
fn a_session_needs_a_policy_it_cannot_assume_one() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    let err = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .expect_err("no policy, no borrow");
    assert!(
        format!("{err}").contains("no sudo policy"),
        "authority is granted, never assumed: {err}"
    );
}

#[test]
fn a_session_cannot_outlive_the_policy_that_permits_it() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        60,
        "test",
    )
    .unwrap();

    let err = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        120,
    )
    .expect_err("120s > 60s ceiling");
    assert!(format!("{err}").contains("at most 60s"), "{err}");

    let err = sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("james").unwrap(),
        999_999,
        "test",
    )
    .unwrap_err();
    assert!(format!("{err}").contains("86400"), "{err}");

    let held = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .expect("inside the ceiling");
    assert_eq!(held.powerful, "estate");
    assert_eq!(held.weak, "stet");
    assert!(
        held.via.is_none(),
        "a first session was passed from nothing"
    );
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .is_some()
    );
}

#[test]
fn a_pen_cannot_borrow_from_itself() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    let err = sudo::grant(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet").unwrap(),
        60,
        "test",
    )
    .unwrap_err();
    assert!(format!("{err}").contains("itself"), "{err}");
    let err = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(format!("{err}").contains("itself"), "{err}");
}

#[test]
fn an_expired_session_stops_counting_the_moment_it_expires() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        60,
        "test",
    )
    .unwrap();
    sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .unwrap();

    conn.execute(
        "UPDATE active_sudo SET expires_at = datetime('now', '-1 second')",
        [],
    )
    .unwrap();
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .is_none(),
        "an expired session is not a narrow permission, it is none"
    );
    assert!(
        sudo::held(&conn, &Pen::new("stet").unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_session_is_passed_down_never_sideways_or_up() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        600,
        "test",
    )
    .unwrap();
    sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        600,
    )
    .unwrap();

    let handed = sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        300,
    )
    .expect("down to a child");
    assert_eq!(handed.weak, "stet/hand");
    assert!(
        handed.via.is_some(),
        "a passed session names where it came from"
    );

    let err = sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("james").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(
        format!("{err}").contains("not a descendant"),
        "up is not down: {err}"
    );

    let err = sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("cline").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(
        format!("{err}").contains("not a descendant"),
        "a peer is not a child: {err}"
    );

    let err = sudo::pass(
        &conn,
        &Pen::new("cline").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("cline/x").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(format!("{err}").contains("holds no live"), "{err}");
}

#[test]
fn a_passed_session_cannot_outlive_the_one_it_came_from() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        600,
        "test",
    )
    .unwrap();
    sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .unwrap();

    let err = sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        300,
    )
    .unwrap_err();
    assert!(format!("{err}").contains("cannot outlive"), "{err}");

    sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        30,
    )
    .expect("inside what is left");
}

#[test]
fn releasing_a_session_kills_everything_it_passed_down() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        600,
        "test",
    )
    .unwrap();
    sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        600,
    )
    .unwrap();
    sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        300,
    )
    .unwrap();
    sudo::pass(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        120,
    )
    .expect("down again");
    assert!(
        !sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty()
    );

    let killed = sudo::release(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
    )
    .unwrap();
    assert_eq!(killed, 3, "the session, the hand's, and the finger's");
    assert!(
        sudo::held(&conn, &Pen::new("stet/hand").unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(
        sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn revoking_the_policy_kills_the_sessions_it_authorised() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        600,
        "test",
    )
    .unwrap();
    sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        600,
    )
    .unwrap();

    let killed = sudo::revoke(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
    )
    .unwrap();
    assert_eq!(killed, 1);
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .is_none(),
        "a policy removed while its sessions ran would be permission wearing a tombstone"
    );
    assert!(
        sudo::sudo(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap(),
            60
        )
        .is_err()
    );
}

#[test]
fn a_boot_spec_applies_what_it_can_and_names_what_it_cannot() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    let spec =
        "estate>stet:600, estate>james:3600, estate->cline:60, estate>stet:99999, , nonsense";
    let (loaded, rejected) = sudo::load(&conn, spec, "configmap");

    assert_eq!(loaded, 2, "two entries are usable");
    assert_eq!(
        rejected.len(),
        3,
        "the rest are named, not swallowed: {rejected:?}"
    );
    assert!(
        rejected.iter().any(|r| r.contains("99999")),
        "a bad duration is rejected, not clamped: {rejected:?}"
    );
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .is_none()
    );

    sudo::sudo(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("estate").unwrap(),
        3600,
    )
    .expect("the good entries landed");
}

#[test]
fn a_lend_sets_the_deadline_and_never_stacks_one() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
    )
    .unwrap();
    let short = sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        30,
    )
    .unwrap();
    let live = sudo::live(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
    )
    .unwrap()
    .expect("live");
    assert_eq!(live.id, short.id, "the newest lend is the one that governs");

    conn.execute(
        "UPDATE active_sudo SET expires_at = datetime('now', '-1 second') WHERE id = ?1",
        rusqlite::params![short.id],
    )
    .unwrap();
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet/hand").unwrap(),
            &Pen::new("stet").unwrap()
        )
        .unwrap()
        .is_none(),
        "a shortened lend must not come back when it lapses"
    );

    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
    )
    .unwrap();
    sudo::pass(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        60,
    )
    .expect("pass down");
    assert!(
        !sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty()
    );
    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        300,
    )
    .unwrap();
    assert!(
        sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty(),
        "the finger's session was passed from the lend that just ended"
    );
}

#[test]
fn retiring_a_pen_ends_the_authority_it_was_given() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
    )
    .unwrap();
    sudo::pass(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        300,
    )
    .expect("pass down");
    assert!(
        !sudo::held(&conn, &Pen::new("stet/hand").unwrap())
            .unwrap()
            .is_empty()
    );

    ellmephant::store::retire(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        ellmephant::store::Rows::Inherit,
        ellmephant::store::History::Memorialize,
    )
    .expect("retire");

    assert!(
        sudo::held(&conn, &Pen::new("stet/hand").unwrap())
            .unwrap()
            .is_empty(),
        "the hand's lend is gone"
    );
    assert!(
        sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty(),
        "and the session passed down from it"
    );
}

#[test]
fn authority_cannot_be_lent_to_or_credited_for_a_ceased_pen() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
    )
    .unwrap();
    ellmephant::store::retire(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        ellmephant::store::Rows::Inherit,
        ellmephant::store::History::Memorialize,
    )
    .expect("retire");

    let err = sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(format!("{err}").contains("retired"), "{err}");

    let err = ellmephant::store::may_act_as(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
    )
    .unwrap_err();
    assert!(
        format!("{err}").contains("ceased pen cannot be credited"),
        "{err}"
    );
}

#[test]
fn borrowing_again_replaces_the_session_instead_of_stacking_one() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        3600,
        "test",
    )
    .unwrap();

    let long = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        600,
    )
    .unwrap();
    let short = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        30,
    )
    .unwrap();
    assert_eq!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .unwrap()
        .id,
        short.id,
        "the newest borrow governs"
    );

    conn.execute(
        "UPDATE active_sudo SET expires_at = datetime('now', '-1 second') WHERE id = ?1",
        rusqlite::params![short.id],
    )
    .unwrap();
    assert!(
        sudo::live(
            &conn,
            &Pen::new("stet").unwrap(),
            &Pen::new("estate").unwrap()
        )
        .unwrap()
        .is_none(),
        "a shortened borrow must not come back when it lapses (the 600s row was {})",
        long.id
    );
}

#[test]
fn a_session_records_why_it_exists() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    let lent = sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        60,
    )
    .expect("lend");
    assert_eq!(lent.source, "lend");
    let policies: i64 = conn
        .query_row("SELECT count(*) FROM sudoers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(policies, 0, "a lend needs no policy, and writes none");

    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet").unwrap(),
        600,
        "test",
    )
    .unwrap();
    let borrowed = sudo::sudo(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .expect("sudo");
    assert_eq!(borrowed.source, "policy");

    let passed = sudo::pass(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        30,
    )
    .expect("pass");
    assert_eq!(passed.source, "policy", "a borrow stays a borrow");
    sudo::lend(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        30,
    )
    .expect("lend");
    let lent = sudo::live(
        &conn,
        &Pen::new("stet/hand/finger-1").unwrap(),
        &Pen::new("stet/hand").unwrap(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(lent.source, "lend");

    let kinds: Vec<String> = conn
        .prepare("SELECT DISTINCT source FROM active_sudo ORDER BY source")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(kinds, vec!["lend".to_string(), "policy".to_string()]);
}

#[test]
fn a_lender_may_end_its_fingers_session_but_a_peer_may_not() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);

    sudo::lend(
        &conn,
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
    )
    .unwrap();
    sudo::pass(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        300,
    )
    .expect("pass down");
    assert!(
        !sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty()
    );

    let err = sudo::release_by(
        &conn,
        &Pen::new("cline").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        &Pen::new("stet").unwrap(),
    )
    .unwrap_err();
    assert!(
        format!("{err}").contains("only that pen or one of its ancestors"),
        "{err}"
    );

    let killed = sudo::release_by(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet/hand/finger-1").unwrap(),
        &Pen::new("stet").unwrap(),
    )
    .expect("release");
    assert_eq!(killed, 1);
    assert!(
        sudo::held(&conn, &Pen::new("stet/hand/finger-1").unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_ceased_pen_can_neither_borrow_nor_be_borrowed_from_and_its_policy_dies_with_it() {
    let (_dir, paths) = temp_store();
    let conn = ellmephant::db::open(&paths).unwrap();
    tree(&conn);
    sudo::grant(
        &conn,
        &Pen::new("estate").unwrap(),
        &Pen::new("stet/hand").unwrap(),
        600,
        "test",
    )
    .unwrap();

    ellmephant::store::retire(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("stet").unwrap(),
        ellmephant::store::Rows::Inherit,
        ellmephant::store::History::Memorialize,
    )
    .expect("retire");

    let policies: i64 = conn
        .query_row("SELECT count(*) FROM sudoers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        policies, 0,
        "a retired pen's policy is authority with no pen behind it"
    );

    let err = sudo::sudo(
        &conn,
        &Pen::new("stet/hand").unwrap(),
        &Pen::new("estate").unwrap(),
        60,
    )
    .unwrap_err();
    assert!(format!("{err}").contains("retired"), "{err}");
}
