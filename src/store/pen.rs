//! One definition of a pen's identity and its place in the tree.
//!
//! Every table used to carry its own `SELECT … FROM pen WHERE lower(name) = lower(?1)`, and
//! modules carried their own recursive walks. The rows are one shape and the questions are:
//! find by name, find by id, the enforcer's identity (a finger answers as its parent), and
//! everything about ancestry. `PenTree` owns the recursive walks so a new caller cannot answer
//! them differently or grow a sixth copy of the same CTE.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
use crate::names::Pen;

pub const COMMONS: &str = "commons";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    pub name: Pen,
    pub kind: String,
    pub parent: Option<i64>,
    pub ceased: Option<String>,
}

const COLUMNS: &str = "id, name, kind, parent_id, ceased_at";

fn row_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        name: r.get::<_, String>(1).and_then(|n| {
            Pen::new(&n).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
        })?,
        kind: r.get(2)?,
        parent: r.get(3)?,
        ceased: r.get(4)?,
    })
}

pub fn find(conn: &Connection, name: &Pen) -> Result<Option<Row>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM pen WHERE lower(name) = lower(?1)"),
            params![name],
            row_of,
        )
        .optional()?)
}

pub fn row(conn: &Connection, name: &Pen) -> Result<Row> {
    find(conn, name)?.ok_or_else(|| Error::Invalid(format!("no pen named {name}")))
}

pub fn by_id(conn: &Connection, id: i64) -> Result<Row> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM pen WHERE id = ?1"),
        params![id],
        row_of,
    )
    .optional()?
    .ok_or_else(|| Error::Invalid(format!("no pen with id {id}")))
}

/// The exact row named, or `None`. No finger rewriting: this is "which row is called this".
pub fn id(conn: &Connection, name: &Pen) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM pen WHERE lower(name) = lower(?1)",
            params![name],
            |r| r.get(0),
        )
        .optional()?)
}

/// The exact row named; a missing pen is an error naming it.
pub fn require(conn: &Connection, name: &Pen) -> Result<i64> {
    id(conn, name)?.ok_or_else(|| Error::Invalid(format!("no pen named {name}")))
}

pub fn commons_id(conn: &Connection) -> Result<Option<i64>> {
    id(conn, &Pen::new(COMMONS)?)
}

/// The pen that ANSWERS for `name`: a finger's parent, or the pen itself. `None` when no name was
/// given; a missing pen is `None` rather than an error, because an owner may legitimately be gone.
pub fn owner(conn: &Connection, name: Option<&Pen>) -> Result<Option<i64>> {
    let Some(name) = name else { return Ok(None) };
    Ok(conn
        .query_row(
            "SELECT CASE WHEN author.kind = 'finger' THEN COALESCE(author.parent_id, author.id)
                         ELSE author.id END
               FROM pen author WHERE lower(author.name) = lower(?1)",
            params![name],
            |r| r.get(0),
        )
        .optional()?)
}

/// One owner for the pen tree's recursive questions: who is above a row, what is below it, and
/// whether one row sits above another. `UNION` in every walk keeps a cycle from looping forever.
#[derive(Debug, Clone, Copy)]
pub struct PenTree<'a> {
    conn: &'a Connection,
}

impl<'a> PenTree<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// The row at `id` and every row above it, nearest first. Missing rows yield an empty walk.
    fn up_rows(&self, id: i64) -> Result<Vec<Row>> {
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE up(id) AS (
                 SELECT id FROM pen WHERE id = ?1
                 UNION
                 SELECT p.parent_id FROM pen p JOIN up u ON p.id = u.id
                  WHERE p.parent_id IS NOT NULL
             )
             SELECT p.id, p.name, p.kind, p.parent_id, p.ceased_at
               FROM pen p JOIN up u ON p.id = u.id",
        )?;
        let rows = stmt
            .query_map(params![id], row_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut by_id: HashMap<i64, Row> = rows.into_iter().map(|r| (r.id, r)).collect();
        let mut out = Vec::new();
        let mut cur = Some(id);
        while let Some(id) = cur {
            let Some(row) = by_id.remove(&id) else {
                break;
            };
            cur = row.parent;
            out.push(row);
        }
        Ok(out)
    }

    /// The STRICT ancestors of `row`, nearest first. Self is not its own ancestor unless a cycle
    /// brings the walk back round to it, in which case the row appears once, as the old walk did.
    pub fn ancestors(&self, row: &Row) -> Result<Vec<Row>> {
        let mut up = self.up_rows(row.id)?;
        if up.first().is_some_and(|r| r.id == row.id) {
            up.remove(0);
        }
        Ok(up)
    }

    /// Every row strictly below `row`. A cycle that reaches back to `row` counts it too, matching
    /// the recursive subtree query this replaces.
    pub fn descendants(&self, row: &Row) -> Result<Vec<Row>> {
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE sub(id) AS (
                 SELECT id FROM pen WHERE parent_id = ?1
                 UNION
                 SELECT c.id FROM pen c JOIN sub s ON c.parent_id = s.id
             )
             SELECT p.id, p.name, p.kind, p.parent_id, p.ceased_at
               FROM pen p JOIN sub s ON p.id = s.id",
        )?;
        let rows = stmt
            .query_map(params![row.id], row_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Is `ancestor` a STRICT ancestor of `descendant`? Self is not below self; callers compare ids
    /// first when self should count. In a cycle, an ancestor that comes back round counts, exactly
    /// as the previous `up` walk answered.
    pub fn is_below(&self, ancestor: i64, descendant: i64) -> Result<bool> {
        Ok(self
            .up_rows(descendant)?
            .iter()
            .any(|r| r.parent == Some(ancestor)))
    }

    /// The stored name of the pen with this id, or `None` when no row has it.
    pub fn name_of(&self, id: i64) -> Result<Option<Pen>> {
        let name: Option<String> = self
            .conn
            .query_row("SELECT name FROM pen WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        name.map(|n| Pen::new(&n)).transpose()
    }
}

/// Is `ancestor` a STRICT ancestor of `descendant`? Kept for callers that only need the predicate;
/// the walk lives in `PenTree`.
pub fn is_below(conn: &Connection, ancestor: i64, descendant: i64) -> Result<bool> {
    PenTree::new(conn).is_below(ancestor, descendant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().expect("memory db");
        conn.execute_batch(
            "CREATE TABLE pen (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 kind TEXT NOT NULL DEFAULT 'self',
                 parent_id INTEGER,
                 ceased_at TEXT
             );
             INSERT INTO pen (id, name, kind, parent_id) VALUES
                 (1, 'estate', 'self', NULL),
                 (2, 'james',  'self', 1),
                 (3, 'stet',   'self', 1),
                 (4, 'hand',   'self', 2),
                 (5, 'finger', 'finger', 4);",
        )
        .expect("schema");
        conn
    }

    #[test]
    fn a_name_finds_its_row_and_require_names_a_missing_pen() {
        let conn = conn();
        assert_eq!(id(&conn, &Pen::new("STET").unwrap()).unwrap(), Some(3));
        assert_eq!(id(&conn, &Pen::new("nobody").unwrap()).unwrap(), None);
        assert_eq!(require(&conn, &Pen::new("stet").unwrap()).unwrap(), 3);
        let err = require(&conn, &Pen::new("nobody").unwrap())
            .unwrap_err()
            .to_string();
        assert!(err.contains("nobody"), "{err}");
        assert!(row(&conn, &Pen::new("nobody").unwrap()).is_err());
    }

    #[test]
    fn a_finger_answers_as_its_parent() {
        let conn = conn();
        assert_eq!(
            owner(&conn, Some(&Pen::new("finger").unwrap())).unwrap(),
            Some(4)
        );
        assert_eq!(
            owner(&conn, Some(&Pen::new("stet").unwrap())).unwrap(),
            Some(3)
        );
        assert_eq!(owner(&conn, None).unwrap(), None);
        assert_eq!(
            owner(&conn, Some(&Pen::new("nobody").unwrap())).unwrap(),
            None
        );
    }

    #[test]
    fn below_is_strict_and_walks_the_whole_chain() {
        let conn = conn();
        assert!(is_below(&conn, 1, 5).unwrap(), "root above a finger");
        assert!(is_below(&conn, 2, 5).unwrap());
        assert!(!is_below(&conn, 5, 2).unwrap(), "down is not up");
        assert!(!is_below(&conn, 2, 2).unwrap(), "self is not below self");
        assert!(!is_below(&conn, 3, 4).unwrap(), "siblings do not reach");
    }

    #[test]
    fn a_cycle_still_terminates() {
        let conn = conn();
        conn.execute("UPDATE pen SET parent_id = 5 WHERE id = 1", [])
            .unwrap();
        assert!(is_below(&conn, 1, 4).unwrap());
        // A cycle makes "strict" meaningless; the walk must simply end. The old loop returned
        // true here too when the ancestor came back round.
        assert!(is_below(&conn, 1, 1).unwrap());
    }

    #[test]
    fn the_tree_walks_ancestors_descendants_and_names() {
        let conn = conn();
        let tree = PenTree::new(&conn);
        let finger = row(&conn, &Pen::new("finger").unwrap()).unwrap();
        let up: Vec<i64> = tree
            .ancestors(&finger)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(up, vec![4, 2, 1], "parent first, root last");
        let estate = row(&conn, &Pen::new("estate").unwrap()).unwrap();
        assert!(tree.ancestors(&estate).unwrap().is_empty());
        let mut down: Vec<i64> = tree
            .descendants(&estate)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        down.sort();
        assert_eq!(down, vec![2, 3, 4, 5], "everything strictly below");
        assert!(tree.descendants(&finger).unwrap().is_empty());
        assert_eq!(tree.name_of(4).unwrap().as_deref(), Some("hand"));
        assert_eq!(tree.name_of(99).unwrap(), None);
    }
}
