use rusqlite::{Connection, params};
use serde::Serialize;

use super::values::{EMERGENCY, MemberState, Membership, OPS_TEAM};
use super::{channel_row, keeper};
use crate::error::{Error, Result};
use crate::names::{ChannelKey, Pen};
use crate::store::pen;

pub(super) fn members_of(conn: &Connection, channel: &str) -> Result<Vec<i64>> {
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

pub fn join(conn: &Connection, pen: &Pen, channel: &ChannelKey) -> Result<()> {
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

pub fn invite(conn: &Connection, actor: &Pen, pen: &Pen, channel: &ChannelKey) -> Result<()> {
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
            "refused: `{pen}` can never be a channel member — a finger or sentinel is a mechanism \
             and `estate` has no entity behind it"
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

pub fn leave(conn: &Connection, pen: &Pen, channel: &ChannelKey) -> Result<()> {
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

#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub pen: Pen,
    pub state: String,
    pub explicit: bool,
    pub since: Option<String>,
}

pub fn members(conn: &Connection, channel: &ChannelKey) -> Result<Vec<Member>> {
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
            r.get::<_, Pen>(0)?,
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
