use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::audience::Reader;
use super::pen;
use super::write::may_write;
use crate::error::{Error, Result};
use crate::names::{Audience, Key, Pen};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalId {
    pub namespace: String,
    pub name: String,
    pub declared: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Frozen {
    pub pen: Pen,
    pub frozen_at: String,
    pub frozen_by: Pen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WhoCan {
    pub key: Key,
    pub owner: Option<Pen>,
    pub commons: bool,
    pub writers: Vec<Pen>,
}

pub fn is_frozen(conn: &Connection, pen: &Pen) -> Result<bool> {
    let frozen: Option<Option<String>> = conn
        .query_row(
            "SELECT frozen_at FROM pen WHERE lower(name) = lower(?1)",
            params![pen],
            |r| r.get(0),
        )
        .optional()?;
    Ok(frozen.flatten().is_some())
}

pub fn ensure_writable(conn: &Connection, pen: &Pen) -> Result<()> {
    if is_frozen(conn, pen)? {
        return Err(Error::Forbidden(format!(
            "{pen} is frozen: its rows still answer, but it may not write until an ancestor unfreezes it"
        )));
    }
    Ok(())
}

fn authorize_freeze(conn: &Connection, target: &Pen, caller: &Pen) -> Result<i64> {
    let target_id = pen::require(conn, target)?;
    let caller_id = pen::require(conn, caller)?;
    let row = pen::by_id(conn, target_id)?;
    if row.name.is(pen::COMMONS) {
        return Err(Error::Invalid(format!(
            "`{}` is the commons sentinel and cannot be frozen",
            row.name
        )));
    }
    if row.ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{target} has been retired: a ceased pen is not frozen or unfrozen"
        )));
    }
    if caller_id != target_id && !pen::PenTree::new(conn).is_below(caller_id, target_id)? {
        return Err(Error::Invalid(format!(
            "{caller} may not freeze or unfreeze {target}: only that pen or one of its ancestors may"
        )));
    }
    Ok(target_id)
}

pub fn freeze(conn: &Connection, target: &Pen, caller: &Pen) -> Result<Frozen> {
    let target_id = authorize_freeze(conn, target, caller)?;
    let caller_id = pen::require(conn, caller)?;
    conn.execute(
        "UPDATE pen SET frozen_at = COALESCE(frozen_at, datetime('now')), frozen_by = COALESCE(frozen_by, ?2)
          WHERE id = ?1",
        params![target_id, caller_id],
    )?;
    let (frozen_at, frozen_by): (String, Option<i64>) = conn.query_row(
        "SELECT frozen_at, frozen_by FROM pen WHERE id = ?1",
        params![target_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let by = match frozen_by {
        Some(id) => pen::PenTree::new(conn)
            .name_of(id)?
            .unwrap_or_else(|| caller.clone()),
        None => caller.clone(),
    };
    Ok(Frozen {
        pen: Pen::new(target.as_str())?,
        frozen_at,
        frozen_by: by,
    })
}

pub fn unfreeze(conn: &Connection, target: &Pen, caller: &Pen) -> Result<()> {
    let target_id = authorize_freeze(conn, target, caller)?;
    conn.execute(
        "UPDATE pen SET frozen_at = NULL, frozen_by = NULL WHERE id = ?1",
        params![target_id],
    )?;
    Ok(())
}

pub fn who_can(conn: &Connection, reader: &Reader, key: &Key) -> Result<WhoCan> {
    let row: Option<(Option<i64>, Audience)> = conn
        .query_row(
            "SELECT owner, audience FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((owner_id, audience)) = row else {
        return Err(Error::NotFound(key.to_string()));
    };
    if !reader.sees(&audience) {
        return Err(Error::NotFound(key.to_string()));
    }
    let commons_id = pen::commons_id(conn)?;
    let owner = match owner_id {
        Some(id) => pen::PenTree::new(conn).name_of(id)?,
        None => None,
    };
    let mut stmt =
        conn.prepare("SELECT name FROM pen WHERE ceased_at IS NULL ORDER BY name COLLATE NOCASE")?;
    let names: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut writers = Vec::new();
    for name in names {
        let candidate = Pen::new(&name)?;
        if candidate.is(pen::COMMONS) {
            continue;
        }
        if may_write(conn, key, Some(&candidate)).is_ok() {
            writers.push(candidate);
        }
    }
    Ok(WhoCan {
        key: key.clone(),
        owner,
        commons: owner_id.is_some() && owner_id == commons_id,
        writers,
    })
}

pub fn declare_external_id(
    conn: &Connection,
    pen: &Pen,
    namespace: &str,
    name: &str,
) -> Result<ExternalId> {
    let namespace = namespace.trim();
    let name = name.trim();
    if namespace.is_empty() || name.is_empty() {
        return Err(Error::Invalid(
            "an external identity needs a non-empty namespace and name".into(),
        ));
    }
    let pen_id = pen::require(conn, pen)?;
    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT pen_id, (SELECT name FROM pen WHERE id = pen_id) FROM pen_external_id
              WHERE namespace = ?1 AND name = ?2",
            params![namespace, name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, holder)) = existing {
        if id == pen_id {
            let declared: String = conn.query_row(
                "SELECT declared FROM pen_external_id WHERE namespace = ?1 AND name = ?2",
                params![namespace, name],
                |r| r.get(0),
            )?;
            return Ok(ExternalId {
                namespace: namespace.to_string(),
                name: name.to_string(),
                declared,
            });
        }
        return Err(Error::Invalid(format!(
            "`{namespace}` `{name}` is already declared by {holder}: one external account cannot be two pens"
        )));
    }
    conn.execute(
        "INSERT INTO pen_external_id (pen_id, namespace, name) VALUES (?1, ?2, ?3)",
        params![pen_id, namespace, name],
    )?;
    let declared: String = conn.query_row(
        "SELECT declared FROM pen_external_id WHERE namespace = ?1 AND name = ?2",
        params![namespace, name],
        |r| r.get(0),
    )?;
    Ok(ExternalId {
        namespace: namespace.to_string(),
        name: name.to_string(),
        declared,
    })
}

pub fn external_ids(conn: &Connection, pen_id: i64) -> Result<Vec<ExternalId>> {
    let mut stmt = conn.prepare(
        "SELECT namespace, name, declared FROM pen_external_id
          WHERE pen_id = ?1 ORDER BY namespace COLLATE NOCASE, name COLLATE NOCASE",
    )?;
    let rows = stmt
        .query_map(params![pen_id], |r| {
            Ok(ExternalId {
                namespace: r.get(0)?,
                name: r.get(1)?,
                declared: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
