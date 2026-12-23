use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::channel_row;
use crate::error::{Error, Result};
use crate::names::{ChannelKey, Pen};
use crate::store::pen;

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub seq: i64,
    pub channel: ChannelKey,
    pub pen: Pen,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pruned_at: Option<String>,
    pub created: String,
}

pub fn send(
    conn: &Connection,
    pen: &Pen,
    channel: &ChannelKey,
    body: &str,
    reply_to: Option<i64>,
) -> Result<Message> {
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::Invalid("a channel message needs a body".into()));
    }
    let channel_row = channel_row(conn, channel)?;
    let channel_name = channel_row.key.clone();
    let pen_id = pen::require(conn, pen)?;
    if body.len() > MAX_BODY_CHARS {
        return Err(Error::Invalid(format!(
            "a channel message is at most {MAX_BODY_CHARS} BYTES; put an artifact in object \
             storage and post a link"
        )));
    }
    if let Some(parent) = reply_to {
        let parent_channel: Option<ChannelKey> = conn
            .query_row(
                "SELECT channel FROM channel_message WHERE seq = ?1",
                params![parent],
                |r| r.get(0),
            )
            .optional()?;
        match parent_channel {
            None => {
                return Err(Error::Invalid(format!(
                    "reply_to {parent} does not exist; a reply to nothing is a new message"
                )));
            }
            Some(key) if !key.eq_ignore_ascii_case(&channel_name) => {
                return Err(Error::Invalid(format!(
                    "reply_to {parent} is in #{key}, not #{channel_name}"
                )));
            }
            Some(_) => {}
        }
    }
    conn.execute(
        "INSERT INTO channel_message (channel, pen_id, body, reply_to)
         VALUES (?1, ?2, ?3, ?4)",
        params![channel_row.key, pen_id, body, reply_to],
    )?;
    message_by_seq(conn, conn.last_insert_rowid())
}

fn message_by_seq(conn: &Connection, seq: i64) -> Result<Message> {
    conn.query_row(
        "SELECT m.seq, m.channel, p.name, m.body, m.reply_to, m.pruned_at, m.created
           FROM channel_message m JOIN pen p ON p.id = m.pen_id
          WHERE m.seq = ?1",
        params![seq],
        |r| {
            Ok(Message {
                seq: r.get(0)?,
                channel: r.get(1)?,
                pen: r.get(2)?,
                body: r.get(3)?,
                reply_to: r.get(4)?,
                pruned_at: r.get(5)?,
                created: r.get(6)?,
            })
        },
    )
    .map_err(Into::into)
}

#[derive(Debug, Clone, Serialize)]
pub struct Unread {
    pub channel: ChannelKey,
    pub count: i64,
    pub oldest_seq: i64,
    pub latest_seq: i64,
}

pub fn unread(conn: &Connection, pen: &Pen) -> Result<Vec<Unread>> {
    let id = pen::require(conn, pen)?;
    let mut stmt = conn.prepare(
        "SELECT m.channel, COUNT(*), MIN(m.seq), MAX(m.seq)
           FROM channel_message m
           LEFT JOIN channel_read r
             ON r.channel = m.channel AND r.pen_id = ?1
          WHERE m.pen_id <> ?1 AND m.seq > COALESCE(r.last_seq, 0)
          GROUP BY m.channel
          ORDER BY m.channel",
    )?;
    let rows = stmt
        .query_map(params![id], |r| {
            Ok(Unread {
                channel: r.get(0)?,
                count: r.get(1)?,
                oldest_seq: r.get(2)?,
                latest_seq: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn head(conn: &Connection, pen: &Pen) -> Result<i64> {
    let id = pen::require(conn, pen)?;
    let head: Option<i64> = conn.query_row(
        "SELECT MAX(seq) FROM channel_message WHERE pen_id <> ?1",
        params![id],
        |r| r.get(0),
    )?;
    Ok(head.unwrap_or(0))
}

pub fn since(conn: &Connection, pen: &Pen, after_seq: i64, limit: i64) -> Result<Vec<Message>> {
    let id = pen::require(conn, pen)?;
    let limit = limit.clamp(1, 500);
    let mut stmt = conn.prepare(
        "SELECT m.seq, m.channel, p.name, m.body, m.reply_to, m.pruned_at, m.created
           FROM channel_message m
           JOIN pen p ON p.id = m.pen_id
          WHERE m.pen_id <> ?1 AND m.seq > ?2
          ORDER BY m.seq
          LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![id, after_seq, limit], |r| {
            Ok(Message {
                seq: r.get(0)?,
                channel: r.get(1)?,
                pen: r.get(2)?,
                body: r.get(3)?,
                reply_to: r.get(4)?,
                pruned_at: r.get(5)?,
                created: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn history(
    conn: &Connection,
    pen: &Pen,
    channel: &ChannelKey,
    since: i64,
    limit: i64,
) -> Result<Vec<Message>> {
    let id = pen::require(conn, pen)?;
    let limit = limit.clamp(1, 500);
    let mut stmt = conn.prepare(
        "SELECT m.seq, m.channel, p.name, m.body, m.reply_to, m.pruned_at, m.created
           FROM channel_message m
           JOIN pen p ON p.id = m.pen_id
          WHERE lower(m.channel) = lower(?1) AND m.seq > ?2
          ORDER BY m.seq
          LIMIT ?3",
    )?;
    let rows = stmt
        .query_map(params![channel, since, limit], |r| {
            Ok(Message {
                seq: r.get(0)?,
                channel: r.get(1)?,
                pen: r.get(2)?,
                body: r.get(3)?,
                reply_to: r.get(4)?,
                pruned_at: r.get(5)?,
                created: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if let Some(last) = rows.last() {
        conn.execute(
            "INSERT INTO channel_read (pen_id, channel, last_seq) VALUES (?1, ?2, ?3)
             ON CONFLICT(pen_id, channel) DO UPDATE
               SET last_seq = MAX(last_seq, excluded.last_seq)",
            params![id, last.channel, last.seq],
        )?;
    }
    Ok(rows)
}

const MAX_BODY_CHARS: usize = 16 * 1024;
