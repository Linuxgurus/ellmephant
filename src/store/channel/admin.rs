use rusqlite::{Connection, params};
use serde::Serialize;

use super::Channel;
use super::values::{Gate, MemberState, Membership};
use super::{channel_row, keeper};
use crate::error::{Error, Result};
use crate::store::pen;

const MIN_KEEP_SECS: i64 = 3600;

pub fn set_retention(
    conn: &Connection,
    pen: &str,
    channel: &str,
    keep_secs: i64,
) -> Result<Channel> {
    if keep_secs < 0 {
        return Err(Error::Invalid("keep_secs cannot be negative".into()));
    }
    if keep_secs > 0 && keep_secs < MIN_KEEP_SECS {
        return Err(Error::Invalid(format!(
            "keep_secs must be 0 (forever) or at least {MIN_KEEP_SECS} seconds; {keep_secs} is \
             shorter than the floor and would expire text before anyone could read it"
        )));
    }
    if keep_secs > 100 * 365 * 24 * 3600 {
        return Err(Error::Invalid("keep_secs is implausibly large".into()));
    }
    if !keeper(pen) {
        return Err(Error::Invalid(format!(
            "refused: setting RETENTION needs `estate` or `james`; the proven caller is `{pen}`. \
             How long a channel keeps its text is a decision, not a preference."
        )));
    }
    let row = channel_row(conn, channel)?;
    if row.keep_secs == keep_secs {
        return Ok(row);
    }
    let pen_id = pen::require(conn, pen)?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE channel SET keep_secs = ?2 WHERE key = ?1",
        params![row.key, keep_secs],
    )?;
    tx.execute(
        "INSERT INTO channel_event (channel, pen_id, action, was, now) VALUES (?1, ?2, 'retention', ?3, ?4)",
        params![row.key, pen_id, row.keep_secs.to_string(), keep_secs.to_string()],
    )?;
    tx.commit()?;
    channel_row(conn, &row.key)
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub at: String,
    pub pen: Option<String>,
    pub action: String,
    pub was: Option<String>,
    pub now: Option<String>,
}

fn valid_key(key: &str) -> Result<String> {
    let key = key.trim().to_ascii_lowercase();
    let ok = !key.is_empty()
        && key.len() <= 48
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    if !ok {
        return Err(Error::Invalid(format!(
            "{key:?} is not a channel key: lowercase letters, digits, `_` and `-`, starting with a letter or digit"
        )));
    }
    Ok(key)
}

pub fn create(
    conn: &Connection,
    pen: &str,
    key: &str,
    title: &str,
    members: &str,
    gate: &str,
) -> Result<Channel> {
    let key = valid_key(key)?;
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::Invalid("a channel needs a title".into()));
    }
    let members = Membership::parse(members)?;
    let gate = Gate::parse(gate)?;
    if (members.requires_keeper() || !gate.is_none()) && !keeper(pen) {
        return Err(Error::Invalid(format!(
            "refused: creating a channel with gate `{gate}` or members `{members}` needs `estate` or `james`; \
             the proven caller is `{pen}`. A channel that can stop a pen writing to the record \
             is not something any pen may make on its own.",
            gate = gate.as_str(),
            members = members.as_str()
        )));
    }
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
    let pen_id = pen::require(conn, pen)?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO channel (key, title, members, gate) VALUES (?1, ?2, ?3, ?4)",
        params![key, title, members.as_str(), gate.as_str()],
    )?;
    if members == Membership::List {
        tx.execute(
            "INSERT OR IGNORE INTO channel_member (channel, pen_id, state) VALUES (?1, ?2, ?3)",
            params![key, pen_id, MemberState::In.as_str()],
        )?;
    }
    tx.execute(
        "INSERT INTO channel_event (channel, pen_id, action, was, now) VALUES (?1, ?2, 'create', NULL, ?3)",
        params![key, pen_id, format!("{}/{}", members.as_str(), gate.as_str())],
    )?;
    tx.commit()?;
    channel_row(conn, &key)
}

pub fn set_gate(conn: &Connection, pen: &str, channel: &str, gate: &str) -> Result<Channel> {
    let gate = Gate::parse(gate)?;
    if !keeper(pen) {
        return Err(Error::Invalid(format!(
            "refused: changing a gate needs `estate` or `james`; the proven caller is `{pen}`"
        )));
    }
    let row = channel_row(conn, channel)?;
    if row.gate == gate.as_str() {
        return Ok(row);
    }
    let pen_id = pen::require(conn, pen)?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE channel SET gate = ?2 WHERE key = ?1",
        params![row.key, gate.as_str()],
    )?;
    tx.execute(
        "INSERT INTO channel_event (channel, pen_id, action, was, now) VALUES (?1, ?2, 'gate', ?3, ?4)",
        params![row.key, pen_id, row.gate, gate.as_str()],
    )?;
    tx.commit()?;
    channel_row(conn, &row.key)
}

pub fn events(conn: &Connection, channel: &str) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare(
        "SELECT e.at, p.name, e.action, e.was, e.now
           FROM channel_event e LEFT JOIN pen p ON p.id = e.pen_id
          WHERE e.channel = ?1
          ORDER BY e.id",
    )?;
    let rows = stmt
        .query_map(params![channel], |r| {
            Ok(Event {
                at: r.get(0)?,
                pen: r.get(1)?,
                action: r.get(2)?,
                was: r.get(3)?,
                now: r.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}
