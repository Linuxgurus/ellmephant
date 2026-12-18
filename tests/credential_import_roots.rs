use ellmephant::config::Paths;
use ellmephant::names::Pen;
use ellmephant::store::credential;

/// A pre-`pen` store has no tree, so every identity it knew is a ROOT. On upgrade the importer used
/// to refuse a credential to each of them ("a root cannot hold a credential") and boot happily, so
/// the self silently wrote as `anonymous` (#212, measured on agent-twine's v14 -> v41 upgrade).
#[test]
fn pre_tree_roots_are_attached_under_the_store_root_and_credentialed() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(dir.path());
    unsafe { std::env::remove_var(credential::BOOT_ENV) };

    // First boot creates the schema and the one root, exactly as the old store stood.
    {
        let conn = ellmephant::db::open(&paths).unwrap();
        for name in ["twine", "stet"] {
            conn.execute(
                "INSERT INTO pen (name, kind, parent_id) VALUES (?1, 'self', NULL)",
                [name],
            )
            .unwrap();
        }
        let roots: i64 = conn
            .query_row(
                "SELECT count(*) FROM pen WHERE parent_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(roots, 3, "the pre-pen store really does have three roots");
    }

    // SAFETY: this is its own test binary, so nothing else reads the environment concurrently.
    unsafe { std::env::set_var(credential::BOOT_ENV, "twine:twine-secret,stet:stet-secret") };

    let conn = ellmephant::db::open(&paths).unwrap();
    for (name, secret) in [("twine", "twine-secret"), ("stet", "stet-secret")] {
        assert_eq!(
            credential::verify(&conn, &Pen::new(name).unwrap(), secret).unwrap(),
            Some(Pen::new(name).unwrap()),
            "{name} must keep its voice across the upgrade, not write as anonymous"
        );
    }

    let roots: i64 = conn
        .query_row(
            "SELECT count(*) FROM pen WHERE parent_id IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        roots, 1,
        "the repair joins the tree; it does not add a root"
    );

    for name in ["twine", "stet"] {
        let parent: Option<String> = conn
            .query_row(
                "SELECT p.name FROM pen c JOIN pen p ON p.id = c.parent_id WHERE c.name = ?1",
                [name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            parent.as_deref(),
            Some("estate"),
            "{name} hangs from the store's root, so it stays retirable"
        );
    }

    unsafe { std::env::remove_var(credential::BOOT_ENV) };
}
