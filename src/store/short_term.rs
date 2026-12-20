use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
use crate::names::Pen;
use crate::store::clock;

pub const MAX_INFORMATION_CHARS: usize = 250;
pub const ENABLED_PENS_KEY: &str = "short_term_enabled_pens";
pub const OVER_CAP_REFUSAL: &str = "too long: remember takes one fact up to 250 characters — split it into facts and send them one at a time";
pub const FLAG_REFUSAL: &str = "remember is not enabled for this pen (short_term_enabled_pens)";

fn enabled_for(conn: &Connection, pen: &Pen) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM config WHERE key = ?1",
            params![ENABLED_PENS_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value.is_some_and(|raw| {
        raw.split(',')
            .map(str::trim)
            .any(|name| name.eq_ignore_ascii_case(pen.as_str()))
    }))
}

fn record_refusal(conn: &Connection, pen: &Pen, size_chars: usize) -> Result<()> {
    conn.execute(
        "INSERT INTO short_term_refusal (pen, size_chars) VALUES (?1, ?2)",
        params![pen.as_str(), size_chars as i64],
    )?;
    Ok(())
}

pub fn remember(
    conn: &Connection,
    information: &str,
    pen: &Pen,
    expiration: Option<&str>,
) -> Result<i64> {
    if !enabled_for(conn, pen)? {
        return Err(Error::Forbidden(FLAG_REFUSAL.into()));
    }
    let size = information.chars().count();
    if information.trim().is_empty() {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(
            "information is required: remember takes one fact up to 250 characters".into(),
        ));
    }
    if size > MAX_INFORMATION_CHARS {
        record_refusal(conn, pen, size)?;
        return Err(Error::Invalid(OVER_CAP_REFUSAL.into()));
    }
    let expiration = match expiration {
        Some(raw) => Some(clock::canonical(conn, raw)?),
        None => None,
    };
    conn.execute(
        "INSERT INTO short_term (information, pen, kind, expiration, status) \
         VALUES (?1, ?2, 'remember', ?3, 'pending')",
        params![information, pen.as_str(), expiration],
    )?;
    Ok(conn.last_insert_rowid())
}
