use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::pen;
use crate::error::{Error, Result};
use crate::names::Pen;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Frozen {
    pub pen: Pen,
    pub frozen_at: String,
    pub frozen_by: Pen,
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
