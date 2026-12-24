use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::names::Pen;

use super::pen;

pub const BOOT_ENV: &str = "ELLMEPHANT_IDENTITIES";

const IMPORTED: &str = "identities_imported";

pub fn digest(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn fresh_secret() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Invalid(format!("no randomness: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn refuse_root(stored: &str, parent: Option<i64>) -> Result<()> {
    if stored.eq_ignore_ascii_case(pen::COMMONS) {
        return Err(Error::Invalid(format!(
            "{stored} is the commons sentinel and cannot hold a credential: it owns deliberate \
             commons rows and never acts"
        )));
    }
    if parent.is_none() {
        return Err(Error::Invalid(format!(
            "{stored} is a root pen and cannot hold a credential: a root's standing changes by \
             configuration, not by an API call"
        )));
    }
    Ok(())
}

pub fn issue(conn: &Connection, pen: &Pen, issued_by: Option<&Pen>) -> Result<String> {
    let pen::Row {
        id,
        name: stored,
        ceased,
        parent,
        ..
    } = pen::row(conn, pen)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{stored} has been retired: a pen that has ceased cannot hold a credential"
        )));
    }
    refuse_root(stored.as_str(), parent)?;
    let exists: Option<i64> = conn
        .query_row(
            "SELECT pen_id FROM pen_credential WHERE pen_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(Error::Invalid(format!(
            "{stored} already has a credential: `mint` issues it once, and `pen rotate` is the remedy"
        )));
    }
    let by = match issued_by {
        Some(name) => Some(pen::require(conn, name)?),
        None => None,
    };
    let secret = fresh_secret()?;
    conn.execute(
        "INSERT INTO pen_credential (pen_id, hash, issued_by) VALUES (?1, ?2, ?3)",
        params![id, digest(&secret), by],
    )?;
    Ok(secret)
}

pub fn rotate(conn: &Connection, caller: Option<&Pen>, target: &Pen) -> Result<String> {
    let pen::Row {
        id,
        name: stored,
        ceased,
        parent,
        ..
    } = pen::row(conn, target)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{stored} has been retired: a pen that has ceased cannot hold a credential"
        )));
    }
    refuse_root(stored.as_str(), parent)?;
    let by = match caller {
        Some(name) => {
            let caller_id = pen::require(conn, name)?;
            if caller_id != id && !pen::is_below(conn, caller_id, id)? {
                return Err(Error::Invalid(format!(
                    "{name} may not rotate {stored}: a pen rotates itself or a descendant, never a peer and never an ancestor"
                )));
            }
            Some(caller_id)
        }
        None => None,
    };
    let secret = fresh_secret()?;
    let hash = digest(&secret);
    let exists: Option<i64> = conn
        .query_row(
            "SELECT pen_id FROM pen_credential WHERE pen_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        conn.execute(
            "INSERT INTO pen_pending_credential (pen_id, hash, issued_by, issued_at)
             VALUES (?1, ?2, ?3, datetime('now'))
             ON CONFLICT(pen_id) DO UPDATE SET
                 hash = excluded.hash,
                 issued_by = excluded.issued_by,
                 issued_at = excluded.issued_at",
            params![id, hash, by],
        )?;
    } else {
        conn.execute(
            "INSERT INTO pen_credential (pen_id, hash, issued_by) VALUES (?1, ?2, ?3)",
            params![id, hash, by],
        )?;
    }
    Ok(secret)
}

fn pending(conn: &Connection, id: i64) -> Result<Option<(String, Option<i64>)>> {
    Ok(conn
        .query_row(
            "SELECT hash, issued_by FROM pen_pending_credential WHERE pen_id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn promote(
    conn: &Connection,
    id: i64,
    pending_hash: &str,
    pending_issued_by: Option<i64>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE pen_credential
            SET hash = ?2,
                issued_by = ?3,
                issued_at = datetime('now'),
                rotated_at = datetime('now')
          WHERE pen_id = ?1
            AND EXISTS (
                SELECT 1 FROM pen_pending_credential
                 WHERE pen_id = ?1 AND hash = ?2
            )",
        params![id, pending_hash, pending_issued_by],
    )?;
    if changed == 0 {
        return Err(Error::Invalid(
            "the pending rotation was superseded or withdrawn; retry".into(),
        ));
    }
    tx.execute(
        "DELETE FROM pen_pending_credential WHERE pen_id = ?1 AND hash = ?2",
        params![id, pending_hash],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn confirm(conn: &Connection, target: &Pen, proof: &str) -> Result<bool> {
    let pen::Row {
        id,
        name: stored,
        ceased,
        ..
    } = pen::row(conn, target)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{stored} has been retired: a pen that has ceased cannot confirm a rotation"
        )));
    }
    let active: Option<String> = conn
        .query_row(
            "SELECT hash FROM pen_credential WHERE pen_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(active_hash) = active else {
        return Err(Error::Invalid(format!(
            "{stored} has no credential to confirm"
        )));
    };
    let proof_hash = digest(proof);
    let Some((pending_hash, pending_by)) = pending(conn, id)? else {
        if same(proof_hash.as_bytes(), active_hash.as_bytes()) {
            return Ok(false);
        }
        return Err(Error::Invalid(format!(
            "{stored} has no pending rotation; present the pending secret to confirm"
        )));
    };
    if !same(proof_hash.as_bytes(), pending_hash.as_bytes()) {
        return Err(Error::Invalid(format!(
            "the presented secret does not match {stored}'s pending rotation"
        )));
    }
    promote(conn, id, &pending_hash, pending_by)?;
    Ok(true)
}

pub fn confirm_provisioning(conn: &Connection, target: &Pen) -> Result<bool> {
    let pen::Row {
        id,
        name: stored,
        ceased,
        ..
    } = pen::row(conn, target)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{stored} has been retired: a pen that has ceased cannot confirm a rotation"
        )));
    }
    let active: Option<String> = conn
        .query_row(
            "SELECT hash FROM pen_credential WHERE pen_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    if active.is_none() {
        return Err(Error::Invalid(format!(
            "{stored} has no credential to confirm"
        )));
    }
    let Some((pending_hash, pending_by)) = pending(conn, id)? else {
        return Ok(false);
    };
    promote(conn, id, &pending_hash, pending_by)?;
    Ok(true)
}

pub fn verify(conn: &Connection, claimed: &Pen, proof: &str) -> Result<Option<Pen>> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT p.name, c.hash, q.hash
               FROM pen p
               JOIN pen_credential c ON c.pen_id = p.id
               LEFT JOIN pen_pending_credential q ON q.pen_id = p.id
              WHERE lower(p.name) = lower(?1)
                AND p.ceased_at IS NULL",
            params![claimed],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((stored, hash, pending)) = row else {
        return Ok(None);
    };
    let proof_hash = digest(proof);
    let active = same(proof_hash.as_bytes(), hash.as_bytes());
    let pending_match = pending
        .as_deref()
        .is_some_and(|h| same(proof_hash.as_bytes(), h.as_bytes()));
    if active || pending_match {
        Ok(Some(Pen::new(&stored)?))
    } else {
        Ok(None)
    }
}

pub fn import_env(conn: &Connection) -> Result<usize> {
    let raw = match std::env::var(BOOT_ENV) {
        Ok(v) if !v.trim().is_empty() => v,
        _ => return Ok(0),
    };
    if already_imported(conn)? {
        return Ok(0);
    }

    let tx = conn.unchecked_transaction()?;
    let mut tally = ImportTally::default();
    for pair in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        import_pair(&tx, pair, &mut tally)?;
    }
    if tally.parsed > 0 {
        tx.execute(
            "INSERT INTO meta (k, v) VALUES (?1, datetime('now'))
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![IMPORTED],
        )?;
    }
    tx.commit()?;
    report(&tally);
    Ok(tally.imported)
}

#[derive(Default)]
struct ImportTally {
    parsed: usize,
    imported: usize,
    uncredentialed: usize,
}

fn already_imported(conn: &Connection) -> Result<bool> {
    let already: Option<String> = conn
        .query_row("SELECT v FROM meta WHERE k = ?1", params![IMPORTED], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(already.is_some())
}

fn import_pair(tx: &Connection, pair: &str, tally: &mut ImportTally) -> Result<()> {
    let Some((name, secret)) = pair.split_once(':') else {
        tracing::warn!(entry = %pair, "identities: expected `name:secret`, skipped");
        return Ok(());
    };
    let (name, secret) = (name.trim(), secret.trim());
    if name.is_empty() || secret.is_empty() {
        tracing::warn!(entry = %pair, "identities: empty name or secret, skipped");
        return Ok(());
    }
    tally.parsed += 1;
    let Some(id) = resolve_import_pen(tx, name)? else {
        tally.uncredentialed += 1;
        return Ok(());
    };
    tally.imported += tx.execute(
        "INSERT OR IGNORE INTO pen_credential (pen_id, hash, issued_by) VALUES (?1, ?2, NULL)",
        params![id, digest(secret)],
    )?;
    Ok(())
}

/// Returns the pen to credential, creating or re-parenting one when the store
/// predates the pen tree. `None` means this name cannot be credentialed safely.
fn resolve_import_pen(tx: &Connection, name: &str) -> Result<Option<i64>> {
    let pen_name = Pen::new(name)?;
    if pen_name.is(pen::COMMONS) {
        tracing::warn!(name = %name, "identities: the commons sentinel cannot hold a credential; skipped");
        return Ok(None);
    }
    if let Err(e) = pen_name.ensure_ascii() {
        tracing::warn!(name = %name, error = %e, "identities: pen name is not ASCII; credential skipped");
        return Ok(None);
    }
    match pen::find(tx, &pen_name)? {
        Some(pen::Row {
            ceased: Some(_), ..
        }) => {
            tracing::warn!(name = %name, "identities: pen is retired; credential skipped");
            Ok(None)
        }
        // ★ A PRE-PEN STORE PRODUCES ROOTS, NOT ORPHANS (#212, measured on agent-twine's upgrade
        // from v14: three roots, and the import refused a credential to every one of them). A
        // name that predates the tree was a root because there was no tree; the repair is the
        // no-row branch below, lifted here: attach it under the store's existing root, THEN
        // credential it, so the self keeps its voice instead of silently writing as `anonymous`.
        Some(pen::Row {
            id, parent: None, ..
        }) => attach_pre_tree_root(tx, name, id),
        Some(row) => Ok(Some(row.id)),
        None => create_under_root(tx, name),
    }
}

fn attach_pre_tree_root(tx: &Connection, name: &str, id: i64) -> Result<Option<i64>> {
    let root: Option<i64> = tx
        .query_row(
            "SELECT id FROM pen WHERE parent_id IS NULL AND id != ?1 ORDER BY id LIMIT 1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root else {
        // The only root in the store — the root itself. It cannot be attached under
        // itself, and a root's standing changes by configuration, not by the import
        // (the guard the existing contract asserts). Count it rather than letting a
        // per-name WARN scroll away.
        tracing::warn!(
            name = %name,
            "identities: the only root cannot be attached under itself; skipped"
        );
        return Ok(None);
    };
    tx.execute(
        "UPDATE pen SET parent_id = ?1 WHERE id = ?2",
        params![root, id],
    )?;
    tracing::warn!(
        name = %name,
        parent_id = root,
        "identities: pre-tree root attached under the store's root so it can be credentialed"
    );
    Ok(Some(id))
}

fn create_under_root(tx: &Connection, name: &str) -> Result<Option<i64>> {
    Pen::new(name)?.ensure_ascii()?;
    let root: Option<i64> = tx
        .query_row(
            "SELECT id FROM pen WHERE parent_id IS NULL ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root else {
        tracing::warn!(name = %name, "identities: no root pen to attach to; skipped");
        return Ok(None);
    };
    tx.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES (?1, 'self', ?2)",
        params![name, root],
    )?;
    tracing::warn!(
        name = %name,
        parent_id = root,
        "identities: no pen row; attached under the root so it stays retirable"
    );
    Ok(Some(tx.last_insert_rowid()))
}

fn report(tally: &ImportTally) {
    if tally.imported > 0 {
        tracing::info!(
            imported = tally.imported,
            env = BOOT_ENV,
            "identities: credentials imported; the table is authoritative from now on"
        );
    }
    if tally.uncredentialed > 0 {
        // One number, not a wall of per-name WARNs that scrolls away. A store that boots with
        // anonymous voices is worse than one that says so.
        tracing::error!(
            uncredentialed = tally.uncredentialed,
            parsed = tally.parsed,
            env = BOOT_ENV,
            "identities: some configured identities could NOT be credentialed and will write as anonymous"
        );
    }
}
