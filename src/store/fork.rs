use rusqlite::{Connection, params};

use super::pen;
use crate::error::{Error, Result};
use crate::names::Pen;

pub const TREE_ENV: &str = "ELLMEPHANT_PEN_TREE";

pub fn set_parent(conn: &Connection, child: &Pen, parent: &Pen) -> Result<()> {
    let child_id = pen::require(conn, child)?;
    let pen::Row {
        parent: child_parent,
        ceased: child_ceased,
        ..
    } = pen::by_id(conn, child_id)?;
    if child_ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{child} has been retired: a tombstone is not re-parented"
        )));
    }
    let parent_id = pen::require(conn, parent)?;
    let pen::Row {
        ceased: parent_ceased,
        ..
    } = pen::by_id(conn, parent_id)?;
    if parent_ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{parent} has been retired: a ceased pen cannot be a parent"
        )));
    }
    if child_id == parent_id {
        return Err(Error::Invalid(format!("{child} cannot be its own parent")));
    }
    if pen::is_below(conn, child_id, parent_id)? {
        return Err(Error::Invalid(format!(
            "{parent} is below {child}: that edge would make the tree a loop"
        )));
    }
    if child_parent == Some(parent_id) {
        return Ok(());
    }
    conn.execute(
        "UPDATE pen SET parent_id = ?2 WHERE id = ?1",
        params![child_id, parent_id],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seeded {
    Attached,
    Already,
    Disagrees(Pen),
}

pub fn seed_parent(conn: &Connection, child: &Pen, parent: &Pen) -> Result<Seeded> {
    let child_id = pen::require(conn, child)?;
    let pen::Row {
        parent: current,
        ceased,
        ..
    } = pen::by_id(conn, child_id)?;
    if current.is_some() {
        let current_name: Pen = conn.query_row(
            "SELECT name FROM pen WHERE id = ?1",
            params![current],
            |r| r.get(0),
        )?;
        let agrees = pen::require(conn, parent)
            .map(|id| Some(id) == current)
            .unwrap_or(false);
        return Ok(if agrees {
            Seeded::Already
        } else {
            Seeded::Disagrees(current_name)
        });
    }
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{child} has been retired: a tombstone is not re-parented"
        )));
    }
    set_parent(conn, child, parent)?;
    Ok(Seeded::Attached)
}

pub fn load_tree_at_boot(conn: &Connection) -> (usize, usize, usize, usize) {
    let Ok(spec) = std::env::var(TREE_ENV) else {
        return (0, 0, 0, 0);
    };
    let (mut attached, mut already, mut disagreed, mut rejected) = (0, 0, 0, 0);
    for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let Some((child, parent)) = entry.split_once('=') else {
            tracing::warn!(spec = %entry, "pen tree: expected `child=parent`");
            rejected += 1;
            continue;
        };
        let (Ok(child), Ok(parent)) = (Pen::new(child.trim()), Pen::new(parent.trim())) else {
            tracing::warn!(spec = %entry, "pen tree: malformed pen name");
            rejected += 1;
            continue;
        };
        match seed_parent(conn, &child, &parent) {
            Ok(Seeded::Attached) => attached += 1,
            Ok(Seeded::Already) => already += 1,
            Ok(Seeded::Disagrees(current)) => {
                tracing::warn!(
                    child = %child.trim(),
                    seed = %parent.trim(),
                    table = %current,
                    "pen tree: seed disagrees with the TABLE — the table wins; change it on purpose with `set_parent`"
                );
                disagreed += 1;
            }
            Err(e) => {
                tracing::warn!(spec = %entry, error = %e, "pen tree: edge rejected, the rest applied");
                rejected += 1;
            }
        }
    }
    tracing::info!(
        attached,
        already,
        disagreed,
        rejected,
        "pen tree: {attached} seeded, {already} already attached, {disagreed} refused in favour of the table, {rejected} malformed"
    );
    (attached, already, disagreed, rejected)
}
