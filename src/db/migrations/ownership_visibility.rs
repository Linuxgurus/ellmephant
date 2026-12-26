use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        params![name],
        |r| r.get(0),
    )?)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    if !table_exists(conn, table)? {
        return Ok(false);
    }
    let found: Option<i64> = conn
        .query_row(
            &format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"),
            params![column],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn run(conn: &Connection) -> Result<()> {
    for index in [
        "memory_audience",
        "memory_owner",
        "config_set_audience",
        "config_read_audience",
    ] {
        conn.execute(&format!("DROP INDEX IF EXISTS {index}"), [])?;
    }
    for (table, column) in [
        ("memory", "audience"),
        ("memory", "owner"),
        ("short_term", "audience"),
        ("short_term_discard", "audience"),
        ("config", "set_audience"),
        ("config", "read_audience"),
        ("config", "owner"),
    ] {
        if column_exists(conn, table, column)? {
            conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?;
        }
    }
    conn.execute_batch(
        "DROP TABLE IF EXISTS pen_event;
         DROP TABLE IF EXISTS private_read;
         DELETE FROM pen WHERE kind = 'sentinel' AND lower(name) = 'commons';",
    )?;
    Ok(())
}
