use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::{ChannelKey, Pen};

mod admin;
mod gate;
mod membership;
mod message;
mod values;

pub use admin::{Event, create, events, set_gate, set_retention};
pub use gate::{Breach, breach, gate};
pub use membership::{Member, invite, join, leave, members};
pub use message::{
    Message, Pruned, Unread, fetch, head, history, present, present_with_turn, prune, send, since,
    unread,
};
pub use values::{
    Class, Clock, EMERGENCY, GATE_ALL, GATE_NONE, GATE_WRITES, Gate, MemberState, Membership,
    OPS_TEAM,
};

#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub key: ChannelKey,
    pub title: String,
    pub members: String,
    pub gate: String,
    pub keep_secs: i64,
    pub grace_secs: i64,
    pub clock: String,
    pub misses_to_gate: i64,
    pub lock_max_secs: i64,
}

fn channel_row(conn: &Connection, key: &ChannelKey) -> Result<Channel> {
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

const GATE_KEEPERS: [&str; 2] = ["estate", "james"];

fn keeper(pen: &Pen) -> bool {
    GATE_KEEPERS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(pen.trim()))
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
