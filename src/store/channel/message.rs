use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::channel_row;
use super::membership::members_of;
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

    if !members_of(conn, &channel_name)?.contains(&pen_id) {
        return Err(Error::Invalid(format!(
            "refused: `{pen}` is not a member of #{channel_name}, so this would be a message to a \
             room it is not in. Join it (open channels) or be invited (list channels) first."
        )));
    }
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

    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO channel_message (channel, pen_id, body, reply_to)
         VALUES (?1, ?2, ?3, ?4)",
        params![channel_row.key, pen_id, body, reply_to],
    )?;
    let seq = tx.last_insert_rowid();

    for member in members_of(&tx, &channel_row.key)? {
        if member == pen_id {
            continue;
        }
        tx.execute(
            "INSERT INTO channel_delivery (seq, pen_id, available_at)
             VALUES (?1, ?2, datetime('now'))",
            params![seq, member],
        )?;
    }
    tx.commit()?;

    message_by_seq(conn, seq)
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

/// A presentation without an explicit turn token (legacy callers): `boundary` is deduped only within
/// the short window. Prefer [`present_with_turn`] when the caller knows its turn.
pub fn present(conn: &Connection, pen: &Pen, boundary: Option<&str>) -> Result<usize> {
    present_with_turn(conn, pen, boundary, None)
}

/// Mark that a turn boundary offered this pen its inbox.
///
/// `turn_id` is the caller's turn identity, distinct from the per-step `boundary` token. While the
/// pen is still in the same turn (same `turn_id`, inside the turn fail-safe) a second presentation
/// is the SAME opportunity: it records that the inbox was offered again and adds no miss, however
/// long the turn runs and however the step token changes. A different (or absent) turn falls back to
/// the short `boundary` window, so a reused token cannot buy permanent immunity.
pub fn present_with_turn(
    conn: &Connection,
    pen: &Pen,
    boundary: Option<&str>,
    turn_id: Option<&str>,
) -> Result<usize> {
    let id = pen::require(conn, pen)?;
    let boundary = boundary.map(str::trim).filter(|b| !b.is_empty());
    let turn = turn_id.map(str::trim).filter(|t| !t.is_empty());

    if let Some(turn) = turn {
        let seen: Option<(Option<String>, i64)> = conn
            .query_row(
                "SELECT turn_id, strftime('%s','now') - strftime('%s', at)
                   FROM channel_boundary WHERE pen_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((seen_turn, age)) = seen
            && seen_turn.as_deref() == Some(turn)
            && (0..=TURN_FAILSAFE_SECS).contains(&age)
        {
            if let Some(name) = boundary {
                conn.execute(
                    "UPDATE channel_boundary SET boundary = ?2 WHERE pen_id = ?1",
                    params![id, name],
                )?;
            }
            conn.execute(
                "INSERT INTO channel_boundary_event (pen_id, boundary, turn_id, counted)
                 VALUES (?1, ?2, ?3, 0)",
                params![id, boundary, turn],
            )?;
            return Ok(0);
        }
    } else if let Some(name) = boundary {
        let seen: Option<(String, i64)> = conn
            .query_row(
                "SELECT boundary, strftime('%s','now') - strftime('%s', at)
                   FROM channel_boundary WHERE pen_id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((seen_name, age)) = seen
            && seen_name == name
            && (0..=BOUNDARY_WINDOW_SECS).contains(&age)
        {
            conn.execute(
                "INSERT INTO channel_boundary_event (pen_id, boundary, turn_id, counted)
                 VALUES (?1, ?2, NULL, 0)",
                params![id, name],
            )?;
            return Ok(0);
        }
    }

    match (boundary, turn) {
        (Some(name), Some(turn)) => {
            conn.execute(
                "INSERT INTO channel_boundary (pen_id, boundary, turn_id, at)
                 VALUES (?1, ?2, ?3, datetime('now'))
                 ON CONFLICT(pen_id) DO UPDATE
                   SET boundary = ?2, turn_id = ?3, at = datetime('now')",
                params![id, name, turn],
            )?;
        }
        (Some(name), None) => {
            conn.execute(
                "INSERT INTO channel_boundary (pen_id, boundary, turn_id, at)
                 VALUES (?1, ?2, NULL, datetime('now'))
                 ON CONFLICT(pen_id) DO UPDATE
                   SET boundary = ?2, turn_id = NULL, at = datetime('now')",
                params![id, name],
            )?;
        }
        (None, Some(turn)) => {
            conn.execute(
                "INSERT INTO channel_boundary (pen_id, boundary, turn_id, at)
                 VALUES (?1, '', ?2, datetime('now'))
                 ON CONFLICT(pen_id) DO UPDATE
                   SET boundary = '', turn_id = ?2, at = datetime('now')",
                params![id, turn],
            )?;
        }
        (None, None) => {
            conn.execute(
                "DELETE FROM channel_boundary WHERE pen_id = ?1",
                params![id],
            )?;
        }
    }
    conn.execute(
        "INSERT INTO channel_boundary_event (pen_id, boundary, turn_id, counted)
         VALUES (?1, ?2, ?3, 1)",
        params![id, boundary, turn],
    )?;
    let n = conn.execute(
        "UPDATE channel_delivery
            SET presented_at = COALESCE(presented_at, datetime('now')),
                misses = misses + 1
          WHERE pen_id = ?1 AND fetched_at IS NULL",
        params![id],
    )?;
    Ok(n)
}

pub fn fetch(
    conn: &Connection,
    pen: &Pen,
    channel: Option<&ChannelKey>,
    limit: i64,
) -> Result<Vec<Message>> {
    let id = pen::require(conn, pen)?;
    let limit = limit.clamp(1, 500);
    let mut stmt = conn.prepare(
        "SELECT m.seq, m.channel, p.name, m.body, m.reply_to, m.pruned_at, m.created
           FROM channel_delivery d
           JOIN channel_message m ON m.seq = d.seq
           JOIN pen p ON p.id = m.pen_id
          WHERE d.pen_id = ?1
            AND d.fetched_at IS NULL
            AND (?2 IS NULL OR lower(m.channel) = lower(?2))
          ORDER BY m.seq
          LIMIT ?3",
    )?;
    let messages = stmt
        .query_map(params![id, channel, limit], |r| {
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
    drop(stmt);

    if !messages.is_empty() {
        let tx = conn.unchecked_transaction()?;
        for m in &messages {
            tx.execute(
                "UPDATE channel_delivery
                    SET fetched_at = datetime('now'),
                        presented_at = COALESCE(presented_at, datetime('now')),
                        misses = 0
                  WHERE seq = ?1 AND pen_id = ?2",
                params![m.seq, id],
            )?;
        }
        tx.commit()?;
    }
    Ok(messages)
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
           FROM channel_delivery d
           JOIN channel_message m ON m.seq = d.seq
          WHERE d.pen_id = ?1 AND d.fetched_at IS NULL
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

#[derive(Debug, Clone, Serialize)]
pub struct Pruned {
    pub channel: ChannelKey,
    pub emptied: usize,
}

pub fn prune(
    conn: &Connection,
    only: Option<&ChannelKey>,
    now: Option<&str>,
) -> Result<Vec<Pruned>> {
    if let Some(key) = only {
        channel_row(conn, key)?;
    }
    let now = now.map(str::to_string).unwrap_or_else(|| {
        conn.query_row("SELECT datetime('now')", [], |r| r.get::<_, String>(0))
            .unwrap_or_default()
    });
    let mut stmt = conn.prepare(
        "SELECT key, keep_secs FROM channel
          WHERE keep_secs > 0 AND (?1 IS NULL OR lower(key) = lower(?1))
          ORDER BY key",
    )?;
    let channels = stmt
        .query_map(params![only], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let tx = conn.unchecked_transaction()?;
    let mut out = Vec::new();
    for (key, keep) in channels {
        let channel = ChannelKey::new(&key)?;
        let emptied = tx.execute(
            "UPDATE channel_message
                SET body = '', pruned_at = ?2
              WHERE channel = ?1
                AND pruned_at IS NULL
                AND created <= datetime(?2, ?3)",
            params![channel, now, format!("-{keep} seconds")],
        )?;
        out.push(Pruned { channel, emptied });
    }
    tx.commit()?;
    Ok(out)
}

const MAX_BODY_CHARS: usize = 16 * 1024;

const BOUNDARY_WINDOW_SECS: i64 = 120;
/// A single turn's fail-safe ceiling for `turn_id` dedupe: the largest `lock_max_secs` scale, so an
/// explicit turn token cannot buy permanent immunity (#168) while a long turn outlives 120s (#339).
const TURN_FAILSAFE_SECS: i64 = 1800;

pub fn head(conn: &Connection, pen: &Pen) -> Result<i64> {
    let id = pen::require(conn, pen)?;
    let head: Option<i64> = conn.query_row(
        "SELECT MAX(seq) FROM channel_delivery WHERE pen_id = ?1",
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
           FROM channel_delivery d
           JOIN channel_message m ON m.seq = d.seq
           JOIN pen p ON p.id = m.pen_id
          WHERE d.pen_id = ?1 AND m.seq > ?2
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
    channel: &ChannelKey,
    since: i64,
    limit: i64,
) -> Result<Vec<Message>> {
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
    Ok(rows)
}
