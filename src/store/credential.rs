use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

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
    if parent.is_none() {
        return Err(Error::Invalid(format!(
            "{stored} is a root pen and cannot hold a credential: a root's standing changes by \
             configuration, not by an API call"
        )));
    }
    Ok(())
}

pub fn issue(conn: &Connection, pen: &str, issued_by: Option<&str>) -> Result<String> {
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
    refuse_root(&stored, parent)?;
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

pub fn rotate(conn: &Connection, caller: Option<&str>, target: &str) -> Result<String> {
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
    refuse_root(&stored, parent)?;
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
    conn.execute(
        "INSERT INTO pen_credential (pen_id, hash, issued_by) VALUES (?1, ?2, ?3)
         ON CONFLICT(pen_id) DO UPDATE SET
             hash       = excluded.hash,
             issued_by  = excluded.issued_by,
             issued_at  = datetime('now'),
             rotated_at = datetime('now')",
        params![id, digest(&secret), by],
    )?;
    Ok(secret)
}

pub fn verify(conn: &Connection, claimed: &str, proof: &str) -> Result<Option<String>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT p.name, c.hash
               FROM pen p
               JOIN pen_credential c ON c.pen_id = p.id
              WHERE lower(p.name) = lower(?1)
                AND p.ceased_at IS NULL",
            params![claimed],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((stored, hash)) = row else {
        return Ok(None);
    };
    Ok(same(digest(proof).as_bytes(), hash.as_bytes()).then_some(stored))
}

pub fn import_env(conn: &Connection) -> Result<usize> {
    let raw = match std::env::var(BOOT_ENV) {
        Ok(v) if !v.trim().is_empty() => v,
        _ => return Ok(0),
    };
    let already: Option<String> = conn
        .query_row("SELECT v FROM meta WHERE k = ?1", params![IMPORTED], |r| {
            r.get(0)
        })
        .optional()?;
    if already.is_some() {
        return Ok(0);
    }

    let tx = conn.unchecked_transaction()?;
    let mut parsed = 0usize;
    let mut imported = 0usize;
    let mut uncredentialed = 0usize;
    for pair in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((name, secret)) = pair.split_once(':') else {
            tracing::warn!(entry = %pair, "identities: expected `name:secret`, skipped");
            continue;
        };
        let (name, secret) = (name.trim(), secret.trim());
        if name.is_empty() || secret.is_empty() {
            tracing::warn!(entry = %pair, "identities: empty name or secret, skipped");
            continue;
        }
        parsed += 1;
        let id: i64 = match pen::find(&tx, name)? {
            Some(pen::Row {
                ceased: Some(_), ..
            }) => {
                uncredentialed += 1;
                tracing::warn!(name = %name, "identities: pen is retired; credential skipped");
                continue;
            }
            // ★ A PRE-PEN STORE PRODUCES ROOTS, NOT ORPHANS (#212, measured on agent-twine's upgrade
            // from v14: three roots, and the import refused a credential to every one of them). A
            // name that predates the tree was a root because there was no tree; the repair is the
            // no-row branch below, lifted here: attach it under the store's existing root, THEN
            // credential it, so the self keeps its voice instead of silently writing as `anonymous`.
            Some(pen::Row {
                id, parent: None, ..
            }) => {
                let root: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM pen WHERE parent_id IS NULL AND id != ?1 ORDER BY id LIMIT 1",
                        params![id],
                        |r| r.get(0),
                    )
                    .optional()?;
                match root {
                    Some(root) => {
                        tx.execute(
                            "UPDATE pen SET parent_id = ?1 WHERE id = ?2",
                            params![root, id],
                        )?;
                        tracing::warn!(
                            name = %name,
                            parent_id = root,
                            "identities: pre-tree root attached under the store's root so it can be credentialed"
                        );
                    }
                    None => {
                        // The only root in the store — the root itself. It cannot be attached under
                        // itself, and a root's standing changes by configuration, not by the import
                        // (the guard the existing contract asserts). Count it rather than letting a
                        // per-name WARN scroll away.
                        uncredentialed += 1;
                        tracing::warn!(
                            name = %name,
                            "identities: the only root cannot be attached under itself; skipped"
                        );
                        continue;
                    }
                }
                id
            }
            Some(row) => row.id,
            None => {
                let root: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM pen WHERE parent_id IS NULL ORDER BY id LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(root) = root else {
                    uncredentialed += 1;
                    tracing::warn!(name = %name, "identities: no root pen to attach to; skipped");
                    continue;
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
                tx.last_insert_rowid()
            }
        };
        imported += tx.execute(
            "INSERT OR IGNORE INTO pen_credential (pen_id, hash, issued_by) VALUES (?1, ?2, NULL)",
            params![id, digest(secret)],
        )?;
    }
    if parsed > 0 {
        tx.execute(
            "INSERT INTO meta (k, v) VALUES (?1, datetime('now'))
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![IMPORTED],
        )?;
    }
    tx.commit()?;
    if imported > 0 {
        tracing::info!(
            imported,
            env = BOOT_ENV,
            "identities: credentials imported; the table is authoritative from now on"
        );
    }
    if uncredentialed > 0 {
        // One number, not a wall of per-name WARNs that scrolls away. A store that boots with
        // anonymous voices is worse than one that says so.
        tracing::error!(
            uncredentialed,
            parsed,
            env = BOOT_ENV,
            "identities: some configured identities could NOT be credentialed and will write as anonymous"
        );
    }
    Ok(imported)
}
