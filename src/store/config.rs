use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const MAX_KEY_LEN: usize = 128;

pub const MAX_VALUE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub key: String,
    pub value: String,
    pub updated_at: String,
    pub source: String,
}

const COLUMNS: &str = "key, value, updated_at, source";

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        key: r.get(0)?,
        value: r.get(1)?,
        updated_at: r.get(2)?,
        source: r.get(3)?,
    })
}

pub fn normalize_key(raw: &str) -> Result<String> {
    let key = raw.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Err(Error::Invalid(
            "a config item needs a non-empty `key`".into(),
        ));
    }
    if key.len() > MAX_KEY_LEN {
        return Err(Error::Invalid(format!(
            "config key is {} bytes; the limit is {MAX_KEY_LEN}",
            key.len()
        )));
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::Invalid(format!(
            "`{raw}` is not a config key: no whitespace or control characters"
        )));
    }
    Ok(key)
}

pub fn normalize_value(raw: &str) -> Result<String> {
    if raw.trim().is_empty() {
        return Err(Error::Invalid(
            "a config value may not be empty; omit the item instead of storing a blank".into(),
        ));
    }
    if raw.len() > MAX_VALUE_BYTES {
        return Err(Error::TooLarge(format!(
            "config value is {} bytes; the limit is {MAX_VALUE_BYTES}",
            raw.len()
        )));
    }
    Ok(raw.to_string())
}

fn load(conn: &Connection, key: &str) -> Result<Option<Item>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM config WHERE key = ?1"),
        params![key],
        row_to_item,
    )
    .optional()
    .map_err(Error::from)
}

pub fn get(conn: &Connection, key: &str) -> Result<Option<Item>> {
    let key = normalize_key(key)?;
    load(conn, &key)
}

pub fn list(conn: &Connection, prefix: Option<&str>) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM config ORDER BY key"))?;
    let rows = stmt.query_map([], row_to_item)?;
    let prefix = prefix.map(|p| p.trim().to_ascii_lowercase());
    let mut out = Vec::new();
    for row in rows {
        let item = row?;
        if prefix
            .as_deref()
            .is_some_and(|p| !p.is_empty() && !item.key.starts_with(p))
        {
            continue;
        }
        out.push(item);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
pub struct ConfigSpec<'a> {
    pub key: &'a str,
    pub value: &'a str,
    pub source: &'a str,
}

pub fn set(conn: &Connection, key: &str, value: &str, source: Option<&str>) -> Result<Item> {
    let key = normalize_key(key)?;
    let value = normalize_value(value)?;
    let Some(_old) = load(conn, &key)? else {
        return Err(Error::NotFound(format!(
            "no config `{key}` — define it first (`config_define`)"
        )));
    };
    conn.execute(
        "UPDATE config
            SET value = ?2,
                updated_at = datetime('now'),
                source = CASE WHEN ?3 IS NULL OR trim(?3) = '' THEN source ELSE ?3 END
          WHERE key = ?1",
        params![key, value, source],
    )?;
    load(conn, &key)?
        .ok_or_else(|| Error::NotFound(format!("config `{key}` vanished while writing it")))
}

pub fn unset(conn: &Connection, key: &str) -> Result<Option<Item>> {
    let key = normalize_key(key)?;
    let Some(old) = load(conn, &key)? else {
        return Ok(None);
    };
    conn.execute("DELETE FROM config WHERE key = ?1", params![key])?;
    Ok(Some(old))
}

pub fn define(conn: &Connection, spec: ConfigSpec<'_>) -> Result<Item> {
    let key = normalize_key(spec.key)?;
    let value = normalize_value(spec.value)?;
    let source = spec.source.trim();
    if source.is_empty() {
        return Err(Error::Invalid(
            "`config_define` needs a `source`: the reason for a value belongs on the row".into(),
        ));
    }
    conn.execute(
        "INSERT INTO config (key, value, updated_at, source)
         VALUES (?1, ?2, datetime('now'), ?3)
         ON CONFLICT (key) DO UPDATE
            SET value = ?2,
                updated_at = datetime('now'),
                source = ?3",
        params![key, value, source],
    )?;
    load(conn, &key)?
        .ok_or_else(|| Error::NotFound(format!("config `{key}` vanished while writing it")))
}
