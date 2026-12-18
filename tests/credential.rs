use ellmephant::config::Paths;
use ellmephant::store::{self, credential};

fn store() -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(dir.path());
    {
        let conn = ellmephant::db::open(&paths).unwrap();
        conn.execute_batch(
            "INSERT INTO pen (name, kind) VALUES ('James', 'self');
             INSERT INTO pen (name, kind) VALUES ('stet', 'self');",
        )
        .unwrap();
    }
    (dir, paths)
}

#[test]
fn mint_issues_a_secret_and_the_child_proves_with_it() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let minted = store::mint(
        &conn,
        &ellmephant::names::Pen::new("James").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "self",
    )
    .unwrap();
    assert_eq!(minted.parent, "James");
    assert_eq!(minted.secret.len(), 64, "32 bytes, hex");
    assert_eq!(
        credential::verify(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &minted.secret
        )
        .unwrap(),
        Some(ellmephant::names::Pen::new("cline").unwrap()),
        "the returned secret is the child's proof"
    );
    assert_eq!(
        credential::verify(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            "wrong"
        )
        .unwrap(),
        None,
        "a wrong proof proves nothing"
    );
}

#[test]
fn rotation_replaces_and_the_old_secret_dies_at_once() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let minted = store::mint(
        &conn,
        &ellmephant::names::Pen::new("James").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "self",
    )
    .unwrap();
    let fresh = credential::rotate(
        &conn,
        Some(&ellmephant::names::Pen::new("cline").unwrap()),
        &ellmephant::names::Pen::new("cline").unwrap(),
    )
    .unwrap();
    assert_ne!(
        fresh, minted.secret,
        "rotation must not return the old secret"
    );
    assert_eq!(
        credential::verify(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &minted.secret
        )
        .unwrap(),
        None,
        "the old secret is dead on the next read (no cache)"
    );
    assert_eq!(
        credential::verify(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &fresh
        )
        .unwrap(),
        Some(ellmephant::names::Pen::new("cline").unwrap())
    );
}

#[test]
fn a_parent_may_rotate_a_descendant_but_a_peer_may_not() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    store::mint(
        &conn,
        &ellmephant::names::Pen::new("James").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "self",
    )
    .unwrap();
    let as_parent = credential::rotate(
        &conn,
        Some(&ellmephant::names::Pen::new("James").unwrap()),
        &ellmephant::names::Pen::new("cline").unwrap(),
    );
    assert!(
        as_parent.is_ok(),
        "a parent rotates its child: {as_parent:?}"
    );
    let as_peer = credential::rotate(
        &conn,
        Some(&ellmephant::names::Pen::new("stet").unwrap()),
        &ellmephant::names::Pen::new("cline").unwrap(),
    );
    assert!(
        format!("{}", as_peer.unwrap_err()).contains("never a peer"),
        "a peer may not rotate"
    );
}

#[test]
fn a_root_pen_cannot_issue_or_rotate_a_credential() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let issued = credential::issue(&conn, &ellmephant::names::Pen::new("James").unwrap(), None);
    assert!(
        format!("{}", issued.unwrap_err()).contains("root pen"),
        "issue must refuse a root with a sentence"
    );
    let rotated = credential::rotate(&conn, None, &ellmephant::names::Pen::new("James").unwrap());
    assert!(
        format!("{}", rotated.unwrap_err()).contains("root pen"),
        "the provisioning door does not make the root act either"
    );
}

#[test]
fn issuing_twice_refuses_with_the_sentence_not_a_constraint() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    store::mint(
        &conn,
        &ellmephant::names::Pen::new("James").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "self",
    )
    .unwrap();
    let err = credential::issue(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        Some(&ellmephant::names::Pen::new("James").unwrap()),
    )
    .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("already has a credential"), "{text}");
    assert!(
        !text.contains("UNIQUE"),
        "the written sentence must surface: {text}"
    );
}

#[test]
fn a_retired_pen_cannot_hold_or_use_a_credential() {
    let (_dir, paths) = store();
    let conn = ellmephant::db::open(&paths).unwrap();
    let minted = store::mint(
        &conn,
        &ellmephant::names::Pen::new("James").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "self",
    )
    .unwrap();
    conn.execute(
        "UPDATE pen SET ceased_at = datetime('now') WHERE name = 'cline'",
        [],
    )
    .unwrap();
    assert_eq!(
        credential::verify(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &minted.secret
        )
        .unwrap(),
        None,
        "ceased_at wins over a live secret"
    );
    assert!(
        credential::rotate(&conn, None, &ellmephant::names::Pen::new("cline").unwrap()).is_err(),
        "and a tombstone is not issued a new one"
    );
}
