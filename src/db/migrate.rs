use rusqlite::Connection;

use crate::error::Result;

const MIGRATIONS: &[(i32, &str, &str)] = &[
    (
        1,
        include_str!("../../migrations/0001_init.sql"),
        "init: memory, links, meta",
    ),
    (
        2,
        include_str!("../../migrations/0002_telemetry.sql"),
        "telemetry: visits, was_useful",
    ),
    (
        3,
        include_str!("../../migrations/0003_times_useful.sql"),
        "rename was_useful -> times_useful",
    ),
    (
        4,
        include_str!("../../migrations/0004_coherent.sql"),
        "coherent: split-review verdict",
    ),
    (
        5,
        include_str!("../../migrations/0005_projects.sql"),
        "projects: project, project_memory",
    ),
    (
        6,
        include_str!("../../migrations/0006_link_type.sql"),
        "link type: bare keys, memory_link.to_type",
    ),
    (
        7,
        include_str!("../../migrations/0007_drop_project_memory.sql"),
        "retire the one-home association: drop project_memory",
    ),
    (
        8,
        include_str!("../../migrations/0008_encode_queue.sql"),
        "encode queue: the documents that still owe the vector index",
    ),
    (
        9,
        include_str!("../../migrations/0009_drop_coherent.sql"),
        "drop coherent: the split-review verdict leaves the schema",
    ),
    (
        10,
        include_str!("../../migrations/0010_rename_doc_hash.sql"),
        "rename doc_hash -> encode_hash: the column says it is this row's embedding state",
    ),
    (
        11,
        include_str!("../../migrations/0011_memory_versions.sql"),
        "memory versions: the state a document change replaces",
    ),
    (
        12,
        include_str!("../../migrations/0012_claims.sql"),
        "claims: an atomic lease over a name",
    ),
    (
        13,
        include_str!("../../migrations/0013_mail.sql"),
        "mail: addressed rows, read by the recipient's cursor",
    ),
    (
        14,
        include_str!("../../migrations/0014_provenance.sql"),
        "provenance: asserted_by (stamped by the store) + origin (declared by the caller)",
    ),
    (
        15,
        include_str!("../../migrations/0015_multi_kind_queue.sql"),
        "the queue keys on a keyslug and carries the rendered text: no hash, no kind column, no retries",
    ),
    (
        16,
        include_str!("../../migrations/0016_drop_encode_hash.sql"),
        "drop memory.encode_hash: the stamp describing a derived index leaves the truth row",
    ),
    (
        17,
        include_str!("../../migrations/0017_memory_fts.sql"),
        "the word index: FTS5 over key/title/body, with all three triggers (soma/ellmephant#62)",
    ),
    (
        18,
        include_str!("../../migrations/0018_memory_audience.sql"),
        "the read audience: public, or exactly one pen (#54/#55)",
    ),
    (
        19,
        include_str!("../../migrations/0019_mail_cursor.sql"),
        "mail cursor: one row per (reader, box), reader resolved from the proven pen",
    ),
    (
        20,
        include_str!("../../migrations/0020_last_written_by.sql"),
        "authorship is write-once; `last_written_by` carries the writer that moves (#107)",
    ),
    (
        21,
        include_str!("../../migrations/0021_pen_registry.sql"),
        "the pen registry: identity as a row, with a parent and a tombstone, so `owner` can exist (#109)",
    ),
    (
        22,
        include_str!("../../migrations/0022_edited_by.sql"),
        "`edited_by`: the author of the state in each snapshot — every record says who wrote it (#109)",
    ),
    (
        23,
        include_str!("../../migrations/0023_owner.sql"),
        "`owner`: responsibility (nullable = commons) plus the ledger of adopt/disclaim/transfer (#109)",
    ),
    (
        24,
        include_str!("../../migrations/0024_sudo.sql"),
        "`sudoers` + `active_sudo`: authority borrowed, bounded and revocable — `estate` has no identity, so its reach is only ever a borrow (#109)",
    ),
    (
        25,
        include_str!("../../migrations/0025_pen_repair.sql"),
        "repair: `anonymous` is a value meaning nobody, never a pen — un-own what the seed gave it (#109)",
    ),
    (
        26,
        include_str!("../../migrations/0026_read_audit.sql"),
        "`private_read`: a read that crosses a boundary is RECORDED, not merely allowed (#129, half of #120)",
    ),
    (
        27,
        include_str!("../../migrations/0027_pen_name_nocase.sql"),
        "pen names are unique CASE-INSENSITIVELY while keeping their spelling — `James` and `james` are one pen",
    ),
    (
        28,
        include_str!("../../migrations/0028_read_borrowed.sql"),
        "`private_read.reason` gains `borrowed`: a read let through by a HELD SESSION is not a subtree read",
    ),
    (
        29,
        include_str!("../../migrations/0029_ellmechat.sql"),
        "ellmechat: channels, the message log, and the delivery ledger — told, presented, listened (#151)",
    ),
    (
        30,
        include_str!("../../migrations/0030_mail_surrogate.sql"),
        "mail surrogates are a GRANT with a scope and a revocation, not an environment variable (#153)",
    ),
    (
        31,
        include_str!("../../migrations/0031_mail_sent_under.sql"),
        "`mail.sent_under`: which grant authorised a surrogate letter — a receipt a reader can check (#154)",
    ),
    (
        32,
        include_str!("../../migrations/0032_channel_admin.sql"),
        "`channel_event`: who created a channel and every gate change after it — a lock gets a name (#161)",
    ),
    (
        33,
        include_str!("../../migrations/0033_channel_retention.sql"),
        "`channel.keep_secs`: retention as a policy on the row; 0 = forever (#163)",
    ),
    (
        34,
        include_str!("../../migrations/0034_channel_boundary.sql"),
        "`channel_boundary`: a turn boundary names itself, so a retry is not a second miss (#159 review)",
    ),
    (
        35,
        include_str!("../../migrations/0035_channel_event_actions.sql"),
        "`channel_event` accepts every action the code writes, via a rebuild — a migration is immutable once it can merge (#168 review)",
    ),
    (
        36,
        include_str!("../../migrations/0036_claim_release_log.sql"),
        "claim release log: who ended a lease they did not hold, and why",
    ),
    (
        37,
        include_str!("../../migrations/0037_pen_credential.sql"),
        "pen credentials: a pen's secret is a hashed row, not an environment variable",
    ),
    (
        38,
        include_str!("../../migrations/0038_config.sql"),
        "`config`: a stored value with a written ACL — who may set it and who may read it, in columns",
    ),
    (
        39,
        include_str!("../../migrations/0039_config_seed_recess.sql"),
        "seed: the daily recess amount and grant time are config rows (estate writes, public reads)",
    ),
    (
        40,
        include_str!("../../migrations/0040_config_seed_sitting.sql"),
        "seed: one recess sitting is 20m; the 2x hard ceiling is derived, and reaching it is a bug",
    ),
    (
        41,
        include_str!("../../migrations/0041_recess_config_moved.sql"),
        "retire: the three recess policy rows moved to brain.db with the bank",
    ),
    (
        42,
        include_str!("../../migrations/0042_history_fts.sql"),
        "words over history: an FTS index of every version, backfilled once",
    ),
    (
        43,
        include_str!("../../migrations/0043_memory_fold.sql"),
        "fold: an append-only cross-pen fold, and the row it absorbed",
    ),
    (
        44,
        include_str!("../../migrations/0044_config_event.sql"),
        "`config_event`: an unset leaves a durable record — actor, old ACL and owner, a hash of the value, never the value (#208 review)",
    ),
    (
        45,
        include_str!("../../migrations/0045_mail_read.sql"),
        "mail: a `read` flag set by `mail_read`, so `unread` is a count of letters (#283)",
    ),
    (
        46,
        include_str!("../../migrations/0046_drop_mail_cursor.sql"),
        "drop `mail_cursor`: read is a flag on the letter, so the cursor has no reader and no job (#283)",
    ),
    (
        47,
        include_str!("../../migrations/0047_mail_fts.sql"),
        "the word index over mail, and the read flag in the box index: `mail_search` and `mail_next` (#285)",
    ),
    (
        48,
        include_str!("../../migrations/0048_memory_keep_until.sql"),
        "`keep_until`: a writer-declared deadline the read filter honours and the sweep purges (#320/#324)",
    ),
    (
        49,
        include_str!("../../migrations/0049_record.sql"),
        "the occurrence shelf on the same door: record table, FTS, observations with keep_until, drainable digest/prune (#342)",
    ),
    (
        50,
        include_str!("../../migrations/0050_channel_turn.sql"),
        "`channel_present`: explicit turn token distinct from the step boundary, plus an append-only boundary ledger (#339)",
    ),
    (
        51,
        include_str!("../../migrations/0051_memory_triage.sql"),
        "`memory_triage`: append-only READ verdicts keyed on hashes of both memory texts (#254)",
    ),
    (
        52,
        include_str!("../../migrations/0052_from_record.sql"),
        "`memory.from_record`: the promoter's stamp naming the record shelf row a memory came from (#258)",
    ),
    (
        53,
        include_str!("../../migrations/0053_pen_name_ascii.sql"),
        "pen names are ASCII-only: non-ASCII letters are refused because case folding is ASCII-only (#198)",
    ),
    (
        54,
        include_str!("../../migrations/0054_short_term.sql"),
        "the short-term memory queue: short_term, short_term_discard and its word index (#390, #391)",
    ),
    (
        55,
        include_str!("../../migrations/0055_short_term_discard_fts_update.sql"),
        "short_term_discard_fts: the missing UPDATE OF information trigger (#402 review nit)",
    ),
    (
        56,
        include_str!("../../migrations/0056_short_term_vec.sql"),
        "short-term vector index support: encoded_at drain/age index; short_term_vec is ensured at runtime (#394)",
    ),
    (
        57,
        include_str!("../../migrations/0057_short_term_refusal.sql"),
        "short_term_refusal: one row per refused remember, so the cap's refusal rate is a query (#392)",
    ),
    (
        58,
        include_str!("../../migrations/0058_short_term_relearning.sql"),
        "short_term_discard: relearn_count and last_relearned_at for the weekly read (#398)",
    ),
    (
        59,
        include_str!("../../migrations/0059_short_term_forget_target.sql"),
        "short_term_forget_target: expected content hash stored on forget queue and discard rows (#400)",
    ),
    (
        60,
        include_str!("../../migrations/0060_short_term_learn.sql"),
        "short_term queue/discard: about, facts and tags for the learn() door (#418)",
    ),
    (
        61,
        include_str!("../../migrations/0061_short_term_audience_public.sql"),
        "short_term queue/discard: NULL audience backfilled to public after learn() default fix",
    ),
    (
        62,
        include_str!("../../migrations/0062_config_granted_by.sql"),
        "config: durable granted_by grantor, NULL for legacy rows (#276)",
    ),
    (
        63,
        include_str!("../../migrations/0063_consistency.sql"),
        "consistency: recheck_by on memory/project, edge author/time on memory_link",
    ),
    (
        64,
        include_str!("../../migrations/0064_pen_authority.sql"),
        "pen freeze and declared external identities (#109/#131)",
    ),
    (
        65,
        include_str!("../../migrations/0065_commons_state.sql"),
        "commons state (#196): a NULL-owner row is commons only with a recorded release receipt; every other NULL-owner row is lost and reported by count and rule",
    ),
    (
        66,
        include_str!("../../migrations/0066_drop_config_granted_by_event.sql"),
        "drop config.granted_by and config_event: the config ACL boundary stays without the grantor record (#445)",
    ),
    (
        67,
        include_str!("../../migrations/0067_drop_borrowed_authority.sql"),
        "drop sudo/lend sessions and policies, declared external IDs and borrowed read-audit rows (#444)",
    ),
    (
        68,
        include_str!("../../migrations/0068_drop_consistency.sql"),
        "drop the unused consistency subsystem: recheck_by, edge author/time, and their indexes (#442)",
    ),
    (
        69,
        include_str!("../../migrations/0069_simplify_channels.sql"),
        "simplify channels (#443): drop the delivery/boundary/event/membership/gate/retention tables and columns; keep rooms, messages and a simple read position",
    ),
    (
        70,
        include_str!("../../migrations/0070_drop_memory_triage.sql"),
        "drop `memory_triage`: the unused READ-verdict ledger leaves the schema (#446)",
    ),
    (
        71,
        include_str!("../../migrations/0071_drop_short_term.sql"),
        "retire the short-term memory queue: drop its tables, FTS indexes and vector index (#448)",
    ),
    (
        72,
        include_str!("../../migrations/0072_retire_short_term_config.sql"),
        "retire the short_term_enabled_pens config row (#450)",
    ),
    (
        73,
        include_str!("../../migrations/0073_pen_pending_credential.sql"),
        "pending credential rotation: old secret stays valid until confirm (#206)",
    ),
    (
        74,
        include_str!("../../migrations/0074_project_link.sql"),
        "project edges: project_link keyed by project key, no FK",
    ),
    (
        75,
        include_str!("../../migrations/0075_project_authorship.sql"),
        "project authorship (asserted_by, last_written_by), typed history_fts and restored project_link trigger (#91)",
    ),
    (
        76,
        include_str!("../../migrations/0076_projects_to_memories.sql"),
        "fold projects into memories: project-tagged memories, rewritten links and tags, old project history/vectors cleared (#465)",
    ),
    (
        77,
        include_str!("../../migrations/0077_drop_project_type.sql"),
        "drop the project and project_link tables and the project link trigger/index (#467)",
    ),
    (
        78,
        include_str!("../../migrations/0078_restore_short_term.sql"),
        "restore the short-term memory queue, discard, refusal and relearn tables and their word indexes (#390)",
    ),
    (
        79,
        include_str!("../../migrations/0079_short_term_affects.sql"),
        "short_term queue/discard: affects hint keys for learn() (#479)",
    ),
    (
        80,
        include_str!("../../migrations/0080_drop_ownership_visibility.sql"),
        "drop ownership and visibility: memory owner/audience, pen_event, private_read, short_term audience, config ACL; remove commons sentinel (#485)",
    ),
    (
        81,
        include_str!("../../migrations/0081_subject_identity.sql"),
        "subject identity: subject table, memory/short_term subject_id, short_term.about -> subject_key, short_term grouping config seeds (#487/#489)",
    ),
    (
        82,
        include_str!("../../migrations/0082_subject_filing.sql"),
        "subject filing config seeds: high-match cosine distance and margin (#509)",
    ),
    (
        83,
        include_str!("../../migrations/0083_subject_match_enabled.sql"),
        "subject match kill switch config seed: OFF by default (#511)",
    ),
    (
        84,
        include_str!("../../migrations/0084_drop_subjects.sql"),
        "drop subject identity: subject table, subject_id columns, subject config seeds, restore short_term.about",
    ),
    (
        85,
        include_str!("../../migrations/0085_undirected_links.sql"),
        "undirected judged memory_link (a_id < b_id, why, asserted_by, asserted_at); bodies untouched, legacy tokens stripped lazily (#523)",
    ),
    (
        86,
        include_str!("../../migrations/0086_memory_chunk.sql"),
        "memory_chunk map of per-chunk vector ids to memory ids (#535)",
    ),
    (
        87,
        include_str!("../../migrations/0087_drop_document_vec.sql"),
        "drop document_vec/document_vec_deleted: chunk vectors are the only memory index; old/deleted are lexical-only (#549)",
    ),
];

pub const COMMONS_REPORT: &str = "migration.0065.commons_state";

/// The SQL a new store will run is checked in twice: once as the file `include_str!` reads, and
/// once as a digest in this manifest. `verify_manifest` compares them, so an edit to an
/// already-applied migration is a red test rather than a silent change to every fresh store.
pub const MANIFEST: &str = include_str!("../../migrations/MANIFEST.sha256");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub version: i32,
    pub file: &'static str,
    pub sha256: &'static str,
}

pub fn digest(sql: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(sql.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// The manifest, in file order. The version is positional: entry N is migration N, which is
/// also asserted, so a row cannot drift away from the file it names.
pub fn declared() -> Result<Vec<Declared>> {
    let mut rows = Vec::new();
    for (i, line) in MANIFEST.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((sha256, file)) = line.split_once("  ") else {
            return Err(crate::error::Error::Config(format!(
                "migrations/MANIFEST.sha256 line {} is not `<sha256>  <file>`: {line:?}",
                i + 1
            )));
        };
        rows.push(Declared {
            version: rows.len() as i32 + 1,
            file: file.trim(),
            sha256: sha256.trim(),
        });
    }
    Ok(rows)
}

/// Fail when the compiled SQL and the checked-in manifest disagree. This is the guard the
/// `PRAGMA user_version`-only ledger never had: it cannot tell a comment edit from a semantic
/// one, and it does not notice either.
pub fn verify_manifest() -> Result<()> {
    let rows = declared()?;
    if rows.len() != MIGRATIONS.len() {
        return Err(crate::error::Error::Config(format!(
            "migrations/MANIFEST.sha256 declares {} migration(s), this binary carries {}. Add the \
             new migration's digest in the same change that adds the file.",
            rows.len(),
            MIGRATIONS.len()
        )));
    }
    for (row, (version, sql, _label)) in rows.iter().zip(MIGRATIONS) {
        if row.version != *version {
            return Err(crate::error::Error::Config(format!(
                "the migration list is not contiguous from v1: position {} is v{version}, and the \
                 manifest is positional. A version may not be skipped or reordered.",
                row.version
            )));
        }
        let prefix = format!("{version:04}_");
        if !row.file.starts_with(&prefix) || !row.file.ends_with(".sql") {
            return Err(crate::error::Error::Config(format!(
                "migrations/MANIFEST.sha256 entry for v{version} names {:?}, which is not \
                 `{prefix}*.sql`",
                row.file
            )));
        }
        let got = digest(sql);
        if got != row.sha256 {
            return Err(crate::error::Error::Config(format!(
                "migration v{version} ({}) changed after it was applied: manifest says {}, the SQL \
                 this binary carries hashes to {got}. A migration is immutable once it can merge; \
                 if this edit is deliberate it needs a NEW migration and a manifest row.",
                row.file, row.sha256
            )));
        }
    }
    Ok(())
}

pub fn version(conn: &Connection) -> Result<i32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

pub fn latest() -> i32 {
    MIGRATIONS.iter().map(|(v, _, _)| *v).max().unwrap_or(0)
}

fn versions() -> Vec<i32> {
    MIGRATIONS.iter().map(|(v, _, _)| *v).collect()
}

pub const ALLOW_STORE_AHEAD: &str = "ELLMEPHANT_ALLOW_STORE_AHEAD";

pub fn run(conn: &Connection) -> Result<()> {
    let allow_ahead = std::env::var(ALLOW_STORE_AHEAD)
        .map(|v| v == "1")
        .unwrap_or(false);
    run_with(conn, allow_ahead)
}

pub fn run_with(conn: &Connection, allow_ahead: bool) -> Result<()> {
    verify_manifest()?;
    let mut current = version(conn)?;
    check_version(current, &versions(), allow_ahead)?;
    for (version, sql, _label) in MIGRATIONS {
        if *version <= current {
            continue;
        }
        let rebuilds_pen = *version == 65;
        if rebuilds_pen {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
        }
        let applied = apply(conn, version, sql);
        if rebuilds_pen {
            conn.pragma_update(None, "foreign_keys", "ON")?;
        }
        applied?;
        if *version == 65
            && let Ok(Some(report)) = crate::db::meta::get(conn, COMMONS_REPORT)
        {
            tracing::info!(report = %report, "migration 0065 commons state report");
        }
        current = *version;
    }
    Ok(())
}

fn apply(conn: &Connection, version: &i32, sql: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if *version == 80 {
        crate::db::migrations::ownership_visibility::run(&tx)?;
    } else {
        tx.execute_batch(sql)?;
    }
    if *version == 76 {
        crate::db::migrations::project_migration::run(&tx)?;
    }
    if *version == 85 {
        crate::db::migrations::undirected_links::run(&tx)?;
    }
    tx.pragma_update(None, "user_version", version)?;
    tx.commit()?;
    Ok(())
}

fn check_version(current: i32, known: &[i32], allow_ahead: bool) -> Result<()> {
    if current == 0 {
        return Ok(());
    }
    let max = known.iter().copied().max().unwrap_or(0);
    if current > max {
        if !allow_ahead {
            return Err(crate::error::Error::Config(format!(
                "STORE IS NEWER THAN THIS BINARY: the store is at schema v{current} and this binary \
                 knows up to v{max}. That is what a rollback looks like. Refusing to read a schema \
                 it cannot honour; if this is deliberate, set {ALLOW_STORE_AHEAD}=1 and it will \
                 proceed with a loud warning."
            )));
        }
        tracing::warn!(
            store = current,
            binary = max,
            "proceeding on a store NEWER than this binary: a rollback is in progress, and any \
             migration this binary is missing has NOT been undone"
        );
    } else if !known.contains(&current) {
        return Err(crate::error::Error::Config(format!(
            "the store is at schema v{current}, which is MISSING from this binary's migration list \
             (it knows {}). A migration was skipped and never applied. This is refused with no \
             override: proceeding would read a schema this binary believes it created.",
            known
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hole_in_the_list_is_refused_even_with_the_rollback_override() {
        let holey = [1, 2, 4];
        for allow in [false, true] {
            let err = check_version(3, &holey, allow)
                .expect_err("a skipped migration must be refused, override or not");
            let text = format!("{err}");
            assert!(
                text.contains("MISSING") && text.contains("no override"),
                "{text}"
            );
        }
        assert!(check_version(4, &holey, false).is_ok());
        assert!(check_version(0, &holey, false).is_ok());
    }

    #[test]
    fn a_store_ahead_is_refused_by_default_and_allowed_by_an_act() {
        let holey = [1, 2, 4];
        let err = check_version(9, &holey, false).expect_err("refused by default");
        let text = format!("{err}");
        assert!(
            text.contains("NEWER") && text.contains(ALLOW_STORE_AHEAD),
            "{text}"
        );
        assert!(
            check_version(9, &holey, true).is_ok(),
            "the override proceeds"
        );
    }
}
