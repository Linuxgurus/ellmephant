use crate::error::{Error, Result};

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

    pub(super) fn is_none(self) -> bool {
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

    pub(super) fn requires_keeper(self) -> bool {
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

    pub(super) fn sql_predicate(channel: &str, pen_id: &str) -> String {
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

    pub(super) fn sql_since(clock: &str, delivery: &str) -> String {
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

    pub(super) fn sql_breach_condition(clock: &str, delivery: &str, grace: &str) -> String {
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
    pub(super) fn gated_by(self, gate: Gate) -> bool {
        gate.allows(self)
    }
}
