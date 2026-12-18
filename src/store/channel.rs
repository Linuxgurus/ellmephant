use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};

use super::pen;

pub const GATE_NONE: &str = Gate::None.as_str();
pub const GATE_WRITES: &str = Gate::Writes.as_str();
pub const GATE_ALL: &str = Gate::All.as_str();

pub const OPS_TEAM: &str = "ops_team";
pub const EMERGENCY: &str = "emergency";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    None,
    Writes,
    All,
}

impl Gate {
    pub const fn as_str(self) -> &'static str {
        match self {
            Gate::None => "none",
            Gate::Writes => "writes",
            Gate::All => "all",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let gate = raw.trim().to_ascii_lowercase();
        match gate.as_str() {
            "none" => Ok(Gate::None),
            "writes" => Ok(Gate::Writes),
            "all" => Ok(Gate::All),
            _ => Err(Error::Invalid(format!(
                "gate must be `none`, `writes` or `all`, not {gate:?}"
            ))),
        }
    }

    pub fn allows(self, class: Class) -> bool {
        match (class, self) {
            (_, Gate::None) => false,
            (Class::Record, Gate::Writes | Gate::All) => true,
            (Class::Acting, Gate::All) => true,
            (Class::Acting, Gate::Writes) => false,
        }
    }

    fn is_none(self) -> bool {
        self == Gate::None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    Open,
    List,
}

impl Membership {
    const ALL: [Membership; 2] = [Membership::Open, Membership::List];

    pub const fn as_str(self) -> &'static str {
        match self {
            Membership::Open => "open",
            Membership::List => "list",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let members = raw.trim().to_ascii_lowercase();
        match members.as_str() {
            "open" => Ok(Membership::Open),
            "list" => Ok(Membership::List),
            _ => Err(Error::Invalid(format!(
                "members must be `open` or `list`, not {members:?}"
            ))),
        }
    }

    pub fn allows(self, state: Option<MemberState>) -> bool {
        match self {
            Membership::Open => state != Some(MemberState::Out),
            Membership::List => state == Some(MemberState::In),
        }
    }

    fn requires_keeper(self) -> bool {
        self == Membership::List
    }

    fn sql_branch(self, channel: &str, pen_id: &str) -> String {
        let mode = self.as_str();
        let (quantifier, state) = match self {
            Membership::Open => ("NOT EXISTS", MemberState::Out),
            Membership::List => ("EXISTS", MemberState::In),
        };
        format!(
            "({channel}.members = '{mode}' AND {quantifier} (
                SELECT 1 FROM channel_member cm
                 WHERE cm.channel = {channel}.key AND cm.pen_id = {pen_id}
                   AND cm.state = '{}'))",
            state.as_str()
        )
    }

    fn sql_predicate(channel: &str, pen_id: &str) -> String {
        let branches: Vec<String> = Self::ALL
            .iter()
            .map(|membership| membership.sql_branch(channel, pen_id))
            .collect();
        format!("({})", branches.join(" OR "))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    In,
    Out,
}

impl MemberState {
    pub const fn as_str(self) -> &'static str {
        match self {
            MemberState::In => "in",
            MemberState::Out => "out",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let state = raw.trim().to_ascii_lowercase();
        match state.as_str() {
            "in" => Ok(MemberState::In),
            "out" => Ok(MemberState::Out),
            _ => Err(Error::Invalid(format!(
                "member state must be `in` or `out`, not {state:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    Send,
    Delivery,
}

impl Clock {
    const ALL: [Clock; 2] = [Clock::Send, Clock::Delivery];

    pub const fn as_str(self) -> &'static str {
        match self {
            Clock::Send => "send",
            Clock::Delivery => "delivery",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let clock = raw.trim().to_ascii_lowercase();
        match clock.as_str() {
            "send" => Ok(Clock::Send),
            "delivery" => Ok(Clock::Delivery),
            _ => Err(Error::Invalid(format!(
                "clock must be `send` or `delivery`, not {clock:?}"
            ))),
        }
    }

    pub fn allows(self, presented: bool) -> bool {
        match self {
            Clock::Send => true,
            Clock::Delivery => presented,
        }
    }

    fn since_expr(self, delivery: &str) -> String {
        match self {
            Clock::Send => format!("{delivery}.available_at"),
            Clock::Delivery => format!("{delivery}.presented_at"),
        }
    }

    fn sql_since(clock: &str, delivery: &str) -> String {
        let branches: Vec<String> = Self::ALL
            .iter()
            .map(|c| {
                format!(
                    "WHEN {clock} = '{}' THEN {}",
                    c.as_str(),
                    c.since_expr(delivery)
                )
            })
            .collect();
        format!("CASE {} END", branches.join(" "))
    }

    fn breach_branch(self, clock: &str, delivery: &str, grace: &str) -> String {
        let mode = self.as_str();
        let since = self.since_expr(delivery);
        match self {
            Clock::Send => format!(
                "({clock} = '{mode}' AND strftime('%s','now') - strftime('%s', {since}) >= {grace})"
            ),
            Clock::Delivery => format!(
                "({clock} = '{mode}' AND {since} IS NOT NULL AND \
                 strftime('%s','now') - strftime('%s', {since}) >= {grace})"
            ),
        }
    }

    fn sql_breach_condition(clock: &str, delivery: &str, grace: &str) -> String {
        let branches: Vec<String> = Self::ALL
            .iter()
            .map(|c| c.breach_branch(clock, delivery, grace))
            .collect();
        format!("({})", branches.join(" OR "))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Record,
    Acting,
}

impl Class {
    fn gated_by(self, gate: Gate) -> bool {
        gate.allows(self)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub key: String,
    pub title: String,
    pub members: String,
    pub gate: String,
    pub keep_secs: i64,
    pub grace_secs: i64,
    pub clock: String,
    pub misses_to_gate: i64,
    pub lock_max_secs: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub seq: i64,
    pub channel: String,
    pub pen: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pruned_at: Option<String>,
    pub created: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Breach {
    pub channel: String,
    pub seq: i64,
    pub gate: String,
    pub since: String,
    pub misses: i64,
    pub age_secs: i64,
    pub lock_age_secs: i64,
    pub lock_max_secs: i64,
}

fn channel_row(conn: &Connection, key: &str) -> Result<Channel> {
    conn.query_row(
        "SELECT key, title, members, gate, keep_secs, grace_secs, clock, misses_to_gate, lock_max_secs
           FROM channel WHERE lower(key) = lower(?1)",
        params![key],
        |r| {
            Ok(Channel {
                key: r.get(0)?,
                title: r.get(1)?,
                members: r.get(2)?,
                gate: r.get(3)?,
                keep_secs: r.get(4)?,
                grace_secs: r.get(5)?,
                clock: r.get(6)?,
                misses_to_gate: r.get(7)?,
                lock_max_secs: r.get(8)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::Invalid(format!("no channel named {key}")))
}

pub fn channels(conn: &Connection) -> Result<Vec<Channel>> {
    let mut stmt = conn.prepare(
        "SELECT key, title, members, gate, keep_secs, grace_secs, clock, misses_to_gate, lock_max_secs
           FROM channel ORDER BY rowid",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Channel {
            key: r.get(0)?,
            title: r.get(1)?,
            members: r.get(2)?,
            gate: r.get(3)?,
            keep_secs: r.get(4)?,
            grace_secs: r.get(5)?,
            clock: r.get(6)?,
            misses_to_gate: r.get(7)?,
            lock_max_secs: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn members_of(conn: &Connection, channel: &str) -> Result<Vec<i64>> {
    let membership = Membership::sql_predicate("c", "p.id");
    let mut stmt = conn.prepare(&format!(
        "SELECT p.id
           FROM pen p JOIN channel c ON lower(c.key) = lower(?1)
          WHERE p.kind = 'self' AND p.ceased_at IS NULL AND lower(p.name) <> 'estate'
            AND {membership}
          ORDER BY p.id"
    ))?;
    let rows = stmt.query_map(params![channel], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn member_targets(channel: &str) -> Vec<String> {
    let mut targets = vec![channel.to_string()];
    if channel.eq_ignore_ascii_case(OPS_TEAM) {
        targets.push(EMERGENCY.to_string());
    }
    targets
}

fn record_membership(
    tx: &Connection,
    targets: &[String],
    member_id: i64,
    state: MemberState,
    event_pen_id: i64,
    event_now: &str,
) -> Result<()> {
    for target in targets {
        tx.execute(
            "INSERT INTO channel_member (channel, pen_id, state) VALUES (?1, ?2, ?3)
             ON CONFLICT(channel, pen_id) DO UPDATE SET state = ?3, at = datetime('now')",
            params![target, member_id, state.as_str()],
        )?;
        tx.execute(
            "INSERT INTO channel_event (channel, pen_id, action, was, now)
             VALUES (?1, ?2, 'members', NULL, ?3)",
            params![target, event_pen_id, event_now],
        )?;
    }
    Ok(())
}

pub fn join(conn: &Connection, pen: &str, channel: &str) -> Result<()> {
    let id = pen::require(conn, pen)?;
    let ch = channel_row(conn, channel)?;
    if Membership::parse(&ch.members)?.requires_keeper() && !keeper(pen) {
        return Err(Error::Invalid(format!(
            "refused: #{chan} is invite-only (`list`); a pen cannot add itself. Ask `estate` or \
             `james` to invite you.",
            chan = ch.key
        )));
    }
    let targets = member_targets(&ch.key);
    let tx = conn.unchecked_transaction()?;
    record_membership(&tx, &targets, id, MemberState::In, id, "joined")?;
    tx.commit()?;
    Ok(())
}

pub fn invite(conn: &Connection, actor: &str, pen: &str, channel: &str) -> Result<()> {
    if !keeper(actor) {
        return Err(Error::Invalid(format!(
            "refused: inviting needs `estate` or `james`; the proven caller is `{actor}`"
        )));
    }
    let id = pen::require(conn, pen)?;
    let (kind, name): (String, String) = conn.query_row(
        "SELECT kind, name FROM pen WHERE id = ?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if kind != "self" || name.eq_ignore_ascii_case("estate") {
        return Err(Error::Invalid(format!(
            "refused: `{pen}` can never be a channel member — a finger is a mechanism and `estate` \
             has no entity behind it"
        )));
    }
    let ch = channel_row(conn, channel)?;
    let targets = member_targets(&ch.key);
    let tx = conn.unchecked_transaction()?;
    let actor_id = pen::require(conn, actor)?;
    record_membership(
        &tx,
        &targets,
        id,
        MemberState::In,
        actor_id,
        &format!("invited {pen}"),
    )?;
    tx.commit()?;
    Ok(())
}

pub fn leave(conn: &Connection, pen: &str, channel: &str) -> Result<()> {
    let id = pen::require(conn, pen)?;
    let ch = channel_row(conn, channel)?;
    if ch.key.eq_ignore_ascii_case(EMERGENCY) {
        let on_team = members_of(conn, OPS_TEAM)?.contains(&id);
        if on_team {
            return Err(Error::Invalid(format!(
                "refused: {pen} is on #{OPS_TEAM}, and ops membership requires #{EMERGENCY}.                  Leave #{OPS_TEAM} first."
            )));
        }
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO channel_member (channel, pen_id, state) VALUES (?1, ?2, ?3)
         ON CONFLICT(channel, pen_id) DO UPDATE SET state = ?3, at = datetime('now')",
        params![ch.key, id, MemberState::Out.as_str()],
    )?;
    tx.execute(
        "INSERT INTO channel_event (channel, pen_id, action, was, now) VALUES (?1, ?2, 'members', ?3, 'left')",
        params![ch.key, id, MemberState::In.as_str()],
    )?;
    tx.execute(
        "UPDATE channel_delivery SET fetched_at = COALESCE(fetched_at, datetime('now'))
          WHERE pen_id = ?1
            AND seq IN (SELECT seq FROM channel_message WHERE channel = ?2)",
        params![id, ch.key],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn send(
    conn: &Connection,
    pen: &str,
    channel: &str,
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
        let parent_channel: Option<String> = conn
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
pub fn present(conn: &Connection, pen: &str, boundary: Option<&str>) -> Result<usize> {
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
    pen: &str,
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
    pen: &str,
    channel: Option<&str>,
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
    pub channel: String,
    pub count: i64,
    pub oldest_seq: i64,
    pub latest_seq: i64,
}

pub fn unread(conn: &Connection, pen: &str) -> Result<Vec<Unread>> {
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
    pub channel: String,
    pub emptied: usize,
}

pub fn prune(conn: &Connection, only: Option<&str>, now: Option<&str>) -> Result<Vec<Pruned>> {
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
        let emptied = tx.execute(
            "UPDATE channel_message
                SET body = '', pruned_at = ?2
              WHERE channel = ?1
                AND pruned_at IS NULL
                AND created <= datetime(?2, ?3)",
            params![key, now, format!("-{keep} seconds")],
        )?;
        out.push(Pruned {
            channel: key,
            emptied,
        });
    }
    tx.commit()?;
    Ok(out)
}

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

const GATE_KEEPERS: [&str; 2] = ["estate", "james"];

const MAX_BODY_CHARS: usize = 16 * 1024;

const MIN_KEEP_SECS: i64 = 3600;
const BOUNDARY_WINDOW_SECS: i64 = 120;
/// A single turn's fail-safe ceiling for `turn_id` dedupe: the largest `lock_max_secs` scale, so an
/// explicit turn token cannot buy permanent immunity (#168) while a long turn outlives 120s (#339).
const TURN_FAILSAFE_SECS: i64 = 1800;

fn keeper(pen: &str) -> bool {
    GATE_KEEPERS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(pen.trim()))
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

#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub pen: String,
    pub state: String,
    pub explicit: bool,
    pub since: Option<String>,
}

pub fn members(conn: &Connection, channel: &str) -> Result<Vec<Member>> {
    let row = channel_row(conn, channel)?;
    let membership = Membership::parse(&row.members)?;
    let mut stmt = conn.prepare(
        "SELECT p.name, m.state, m.at
           FROM pen p
           LEFT JOIN channel_member m ON m.channel = ?1 AND m.pen_id = p.id
          WHERE p.kind = 'self' AND p.ceased_at IS NULL AND lower(p.name) <> 'estate'
          ORDER BY p.name",
    )?;
    let rows = stmt.query_map(params![row.key], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (pen, state, at) = row?;
        let state = state.as_deref().map(MemberState::parse).transpose()?;
        if !membership.allows(state) {
            continue;
        }
        let explicit = match membership {
            Membership::List => true,
            Membership::Open => state == Some(MemberState::In),
        };
        out.push(Member {
            pen,
            state: MemberState::In.as_str().to_string(),
            explicit,
            since: if membership == Membership::List {
                at
            } else {
                None
            },
        });
    }
    Ok(out)
}

pub fn head(conn: &Connection, pen: &str) -> Result<i64> {
    let id = pen::require(conn, pen)?;
    let head: Option<i64> = conn.query_row(
        "SELECT MAX(seq) FROM channel_delivery WHERE pen_id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    Ok(head.unwrap_or(0))
}

pub fn since(conn: &Connection, pen: &str, after_seq: i64, limit: i64) -> Result<Vec<Message>> {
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

pub fn history(conn: &Connection, channel: &str, since: i64, limit: i64) -> Result<Vec<Message>> {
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

pub fn breach(conn: &Connection, pen: &str) -> Result<Option<Breach>> {
    let id = pen::require(conn, pen)?;
    let membership = Membership::sql_predicate("c", "d.pen_id");
    let since = Clock::sql_since("c.clock", "d");
    let clock = Clock::sql_breach_condition("c.clock", "d", "c.grace_secs");
    let sql = format!(
        "SELECT c.key, m.seq, c.gate,
                {since} AS since,
                d.misses,
                strftime('%s', 'now') - strftime('%s', {since}) AS age_secs,
                strftime('%s', 'now')
                  - strftime('%s', COALESCE(d.presented_at, d.available_at)) AS lock_age_secs,
                c.lock_max_secs
           FROM channel_delivery d
           JOIN channel_message m ON m.seq = d.seq
           JOIN channel c ON c.key = m.channel
          WHERE d.pen_id = ?1
            AND d.fetched_at IS NULL
            AND c.gate <> '{}'
            AND {membership}
            AND d.misses >= c.misses_to_gate
            AND {clock}
          ORDER BY m.seq
          LIMIT 1",
        Gate::None.as_str()
    );
    let found = conn
        .query_row(&sql, params![id], |r| {
            Ok(Breach {
                channel: r.get(0)?,
                seq: r.get(1)?,
                gate: r.get(2)?,
                since: r.get(3)?,
                misses: r.get(4)?,
                age_secs: r.get(5)?,
                lock_age_secs: r.get(6)?,
                lock_max_secs: r.get(7)?,
            })
        })
        .optional()?;
    Ok(found)
}

pub fn gate(conn: &Connection, pen: &str, class: Class) -> Result<()> {
    match breach(conn, pen) {
        Ok(Some(b)) if class.gated_by(Gate::parse(&b.gate).unwrap_or(Gate::None)) => {
            if b.lock_max_secs > 0 && b.lock_age_secs >= b.lock_max_secs {
                if let Ok(id) = pen::require(conn, pen) {
                    let tx = conn.unchecked_transaction();
                    if let Ok(tx) = tx {
                        let _ = tx.execute(
                            "UPDATE channel_delivery
                                SET misses = 0, presented_at = NULL
                              WHERE seq = ?1 AND pen_id = ?2",
                            params![b.seq, id],
                        );
                        let _ = tx.execute(
                            "INSERT INTO channel_event (channel, pen_id, action, was, now)
                             VALUES (?1, ?2, 'expiry', ?3, 'released')",
                            params![b.channel, id, format!("lock_age_secs={}", b.lock_age_secs)],
                        );
                        let _ = tx.commit();
                    }
                }
                tracing::warn!(
                    pen,
                    channel = %b.channel,
                    seq = b.seq,
                    lock_age_secs = b.lock_age_secs,
                    "ellmechat lock expired without a fetch; released and recorded"
                );
                return Ok(());
            }
            Err(Error::Invalid(format!(
                "refused: #{} message {} was offered {} time(s) and has not been fetched \
                 (since {}). The store has moved since you last listened; fetch the channel \
                 before changing the record. Reading is always allowed.",
                b.channel, b.seq, b.misses, b.since
            )))
        }
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!(pen, error = %e, "gate could not read its ledger; failing open");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_map_to_gates() {
        assert!(!Class::Record.gated_by(Gate::None));
        assert!(Class::Record.gated_by(Gate::Writes));
        assert!(Class::Record.gated_by(Gate::All));
        assert!(
            !Class::Acting.gated_by(Gate::Writes),
            "writes does not stop acting"
        );
        assert!(Class::Acting.gated_by(Gate::All));
    }

    #[test]
    fn gate_parses_only_known_modes_case_insensitively() {
        assert_eq!(Gate::parse("none").unwrap(), Gate::None);
        assert_eq!(Gate::parse(" WRITES ").unwrap(), Gate::Writes);
        assert_eq!(Gate::parse("All").unwrap(), Gate::All);
        for gate in [Gate::None, Gate::Writes, Gate::All] {
            assert_eq!(Gate::parse(gate.as_str()).unwrap(), gate);
        }
        let err = Gate::parse("everything").expect_err("unknown gate");
        assert!(
            err.to_string().contains("`none`, `writes` or `all`"),
            "{err}"
        );
        assert_eq!(GATE_ALL, Gate::All.as_str());
    }

    #[test]
    fn membership_parses_and_allows_effective_states() {
        assert_eq!(Membership::parse("open").unwrap(), Membership::Open);
        assert_eq!(Membership::parse(" LIST ").unwrap(), Membership::List);
        assert!(Membership::parse("invite").is_err());
        assert!(Membership::Open.allows(None));
        assert!(Membership::Open.allows(Some(MemberState::In)));
        assert!(!Membership::Open.allows(Some(MemberState::Out)));
        assert!(!Membership::List.allows(None));
        assert!(Membership::List.allows(Some(MemberState::In)));
        assert!(!Membership::List.allows(Some(MemberState::Out)));
        assert!(Membership::List.requires_keeper());
        assert!(!Membership::Open.requires_keeper());
    }

    #[test]
    fn member_state_parses_both_values() {
        assert_eq!(MemberState::parse("in").unwrap(), MemberState::In);
        assert_eq!(MemberState::parse("OUT").unwrap(), MemberState::Out);
        assert!(MemberState::parse("maybe").is_err());
    }

    #[test]
    fn clock_parses_and_allows_only_started_windows() {
        assert_eq!(Clock::parse("send").unwrap(), Clock::Send);
        assert_eq!(Clock::parse(" Delivery ").unwrap(), Clock::Delivery);
        assert!(Clock::parse("wall").is_err());
        assert!(Clock::Send.allows(false));
        assert!(!Clock::Delivery.allows(false));
        assert!(Clock::Delivery.allows(true));
    }
}
