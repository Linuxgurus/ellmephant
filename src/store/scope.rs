use std::collections::HashSet;

use rusqlite::Connection;
use rusqlite::types::Value;

const LIVE: &str = "(keep_until IS NULL OR keep_until > datetime('now'))";

#[derive(Debug, Clone, Default)]
pub struct Scope;

impl Scope {
    pub fn all_live() -> Self {
        Scope
    }

    fn where_clause(clause: &str) -> String {
        if clause.trim().is_empty() {
            format!(" WHERE {LIVE}")
        } else {
            format!(" WHERE ({LIVE}) AND ({clause})")
        }
    }

    fn merged(extra: &[Value]) -> Vec<Value> {
        extra.to_vec()
    }

    pub fn query_row<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<T> {
        let sql = template.replace("{pred}", LIVE);
        let binds = Self::merged(extra);
        Ok(conn.query_row(&sql, rusqlite::params_from_iter(binds), map)?)
    }

    pub fn query<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<Vec<T>> {
        let sql = template.replace("{pred}", LIVE);
        let binds = Self::merged(extra);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), map)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn row<T>(
        &self,
        conn: &Connection,
        template: &str,
        map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<T> {
        self.query_row(conn, template, &[], map)
    }

    pub fn rows<T>(
        &self,
        conn: &Connection,
        template: &str,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<Vec<T>> {
        self.query(conn, template, &[], map)
    }

    pub fn count(&self, conn: &Connection, table: &str, clause: &str) -> crate::error::Result<i64> {
        self.row(
            conn,
            &format!("SELECT count(*) FROM {table}{}", Self::where_clause(clause)),
            |r| r.get(0),
        )
    }

    pub fn sum(
        &self,
        conn: &Connection,
        table: &str,
        expr: &str,
        clause: &str,
    ) -> crate::error::Result<i64> {
        self.row(
            conn,
            &format!(
                "SELECT coalesce(sum({expr}), 0) FROM {table}{}",
                Self::where_clause(clause)
            ),
            |r| r.get(0),
        )
    }

    pub fn ids(
        &self,
        conn: &Connection,
        table: &str,
        clause: &str,
    ) -> crate::error::Result<HashSet<i64>> {
        let ids = self.rows(
            conn,
            &format!("SELECT id FROM {table}{}", Self::where_clause(clause)),
            |r| r.get(0),
        )?;
        Ok(ids.into_iter().collect())
    }
}
