use rusqlite::{Connection, params};

use super::Channel;
use super::channel_row;
use crate::error::{Error, Result};
use crate::names::{ChannelKey, Pen};
use crate::store::pen;

pub fn create(conn: &Connection, pen: &Pen, key: &ChannelKey, title: &str) -> Result<Channel> {
    let key = key.clone();
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::Invalid("a channel needs a title".into()));
    }
    pen::require(conn, pen)?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM channel WHERE lower(key) = lower(?1))",
        params![key],
        |r| r.get(0),
    )?;
    if exists {
        return Err(Error::Invalid(format!(
            "#{key} already exists; a channel is created once"
        )));
    }
    conn.execute(
        "INSERT INTO channel (key, title) VALUES (?1, ?2)",
        params![key, title],
    )?;
    channel_row(conn, &key)
}
