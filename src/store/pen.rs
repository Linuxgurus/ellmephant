//! One definition of a pen's identity and its place in the tree.
//!
//! Every table used to carry its own `SELECT … FROM pen WHERE lower(name) = lower(?1)`, and two
//! modules carried the same ancestor walk. The rows are one shape and the questions are four:
//! find by name, find by id, the enforcer's identity (a finger answers as its parent), and "is
//! this pen below that one". They live here so a new table cannot answer one of them differently.

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub parent: Option<i64>,
    pub ceased: Option<String>,
}

const COLUMNS: &str = "id, name, kind, parent_id, ceased_at";

fn row_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        parent: r.get(3)?,
        ceased: r.get(4)?,
    })
}

pub fn find(conn: &Connection, name: &str) -> Result<Option<Row>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM pen WHERE lower(name) = lower(?1)"),
            params![name],
            row_of,
        )
        .optional()?)
}

pub fn row(conn: &Connection, name: &str) -> Result<Row> {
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
pub fn id(conn: &Connection, name: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM pen WHERE lower(name) = lower(?1)",
            params![name],
            |r| r.get(0),
        )
        .optional()?)
}

/// The exact row named; a missing pen is an error naming it.
pub fn require(conn: &Connection, name: &str) -> Result<i64> {
    id(conn, name)?.ok_or_else(|| Error::Invalid(format!("no pen named {name}")))
}

/// The pen that ANSWERS for `name`: a finger's parent, or the pen itself. `None` when no name was
/// given; a missing pen is `None` rather than an error, because an owner may legitimately be gone.
pub fn owner(conn: &Connection, name: Option<&str>) -> Result<Option<i64>> {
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

/// Is `ancestor` a STRICT ancestor of `descendant`? Self is not below self; callers compare ids
/// first when self should count. One recursive query, the same shape the audience reader uses.
pub fn is_below(conn: &Connection, ancestor: i64, descendant: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "WITH RECURSIVE up(id, parent_id) AS (
                 SELECT id, parent_id FROM pen WHERE id = ?2
                 UNION
                 SELECT p.id, p.parent_id FROM pen p JOIN up u ON p.id = u.parent_id
             )
             SELECT 1 FROM up WHERE parent_id = ?1 LIMIT 1",
            params![ancestor, descendant],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some())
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
        assert_eq!(id(&conn, "STET").unwrap(), Some(3));
        assert_eq!(id(&conn, "nobody").unwrap(), None);
        assert_eq!(require(&conn, "stet").unwrap(), 3);
        let err = require(&conn, "nobody").unwrap_err().to_string();
        assert!(err.contains("nobody"), "{err}");
        assert!(row(&conn, "nobody").is_err());
    }

    #[test]
    fn a_finger_answers_as_its_parent() {
        let conn = conn();
        assert_eq!(owner(&conn, Some("finger")).unwrap(), Some(4));
        assert_eq!(owner(&conn, Some("stet")).unwrap(), Some(3));
        assert_eq!(owner(&conn, None).unwrap(), None);
        assert_eq!(owner(&conn, Some("nobody")).unwrap(), None);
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
}
