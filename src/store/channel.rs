use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::ChannelKey;

mod admin;
mod message;

pub use admin::create;
pub use message::{Message, Unread, head, history, send, since, unread};

#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub key: ChannelKey,
    pub title: String,
}

fn channel_row(conn: &Connection, key: &ChannelKey) -> Result<Channel> {
    conn.query_row(
        "SELECT key, title FROM channel WHERE lower(key) = lower(?1)",
        params![key],
        |r| {
            Ok(Channel {
                key: r.get(0)?,
                title: r.get(1)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::Invalid(format!("no channel named {key}")))
}

pub fn channels(conn: &Connection) -> Result<Vec<Channel>> {
    let mut stmt = conn.prepare("SELECT key, title FROM channel ORDER BY rowid")?;
    let rows = stmt.query_map([], |r| {
        Ok(Channel {
            key: r.get(0)?,
            title: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}
