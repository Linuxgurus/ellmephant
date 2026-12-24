use rusqlite::{Connection, params};

use crate::error::Result;
use crate::store::links::Kind;
use crate::store::{encode, links, version};

pub(crate) fn write_links(conn: &Connection, project_key: &str, state: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM project_link WHERE project_key = ?1",
        params![project_key],
    )?;
    for (kind, target) in links::extract_links(state) {
        if kind == links::Kind::Project && target == project_key {
            continue;
        }
        conn.execute(
            "INSERT OR IGNORE INTO project_link (project_key, to_key, to_type, rel)
             VALUES (?1, ?2, ?3, 'see')",
            params![project_key, target, kind.as_str()],
        )?;
    }
    Ok(())
}

pub(crate) fn rewrite_states(conn: &Connection, from: &str, to: &str) -> Result<usize> {
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut stmt =
            conn.prepare("SELECT rowid, key, title, goal, state FROM project ORDER BY key")?;
        let mapped = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut changed_projects = 0;
    for (rowid, key, title, goal, state) in rows {
        let (next, changed) = links::rewrite_links(&state, from, to);
        if !changed {
            continue;
        }
        version::snapshot(conn, Kind::Project, rowid, &key, Some("link rewrite"))?;
        conn.execute(
            "UPDATE project SET state = ?2, updated = datetime('now') WHERE key = ?1",
            params![key, next],
        )?;
        write_links(conn, &key, &next)?;
        encode::enqueue_project(conn, &key, &title, &goal, &next, encode::PRIORITY_LIVE)?;
        changed_projects += 1;
    }
    Ok(changed_projects)
}

pub(crate) fn reparse(conn: &Connection) -> Result<usize> {
    conn.execute(
        "DELETE FROM project_link WHERE project_key NOT IN (SELECT key FROM project)",
        [],
    )?;
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT key, state FROM project ORDER BY key")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (key, state) in &rows {
        write_links(conn, key, state)?;
    }
    Ok(rows.len())
}
