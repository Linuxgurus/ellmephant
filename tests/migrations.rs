//! #264 — an applied migration is immutable, and the checked-in digest is what says so.

use std::path::Path;

use ellmephant::db::migrate;

#[test]
fn every_migration_matches_its_checked_in_digest() {
    migrate::verify_manifest()
        .expect("migrations/MANIFEST.sha256 disagrees with the compiled migration list");
}

#[test]
fn the_manifest_names_every_file_in_the_directory() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .expect("read migrations directory")
        .map(|entry| entry.expect("directory entry"))
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "sql"))
        .map(|entry| {
            entry
                .file_name()
                .into_string()
                .expect("migration file name is utf-8")
        })
        .collect();
    files.sort();

    let rows = migrate::declared().expect("manifest parses");
    let named: Vec<String> = rows.iter().map(|row| row.file.to_string()).collect();
    assert_eq!(
        named, files,
        "every migration file needs a manifest row, in the same order"
    );
    assert_eq!(
        rows.len(),
        migrate::latest() as usize,
        "the manifest, the directory and the binary carry the same count"
    );
}

#[test]
fn one_byte_is_a_different_migration() {
    assert_ne!(migrate::digest("SELECT 1;"), migrate::digest("SELECT 2;"));
    assert_eq!(
        migrate::digest("SELECT 1;").len(),
        64,
        "a sha256 in lowercase hex"
    );
}
