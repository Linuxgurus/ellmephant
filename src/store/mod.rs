pub mod append;
pub mod audience;
pub mod audit;
pub mod banner;
pub mod channel;
pub mod claim;
pub mod clock;
pub mod codec;
pub mod config;
pub mod consistency;
pub mod consolidator;
pub mod credential;
mod delete;
pub mod dupes;
pub mod encode;
pub mod expire;
pub mod garbage;
pub mod health;
pub mod key;
pub mod links;
pub mod mail;
pub mod maintain;
pub mod near;
pub mod pen;
pub mod project;
pub mod record;
pub mod rel;
pub mod relation;
pub mod reminisce;
pub mod rename;
mod rules;
pub mod session;
pub mod shape;
pub mod short_term;
pub mod short_term_vec;
pub mod slug;
pub mod snapshot;
pub mod stats;
pub mod style;
pub mod sudo;
pub mod tags;
pub mod triage;
pub mod version;
pub mod visibility;

mod fork;
mod memory;
mod pen_authority;
mod pen_life;
mod telemetry;
mod write;

use serde::{Deserialize, Serialize};

use crate::names::{Audience, Key, Pen};

pub use delete::delete;
pub use fork::{Seeded, load_tree_at_boot, seed_parent, set_parent};
pub use memory::{Summary, Unowned, all, get, get_by_id, keys, summaries, unowned};
pub use pen_authority::{
    ExternalId, Frozen, WhoCan, declare_external_id, ensure_writable, external_ids, freeze,
    is_frozen, unfreeze, who_can,
};
pub use pen_life::{
    History, Minted, PenEvent, RetirePreview, Rows, Whois, adopt, assign, disclaim,
    ensure_name_uniqueness, may_act_as, mint, pen_events, retire, retire_preview, transfer, whois,
};
pub use telemetry::{UsefulSweep, record_useful, record_useful_many, record_visit};
pub use write::{COMMONS_WRITE_RULE, MAX_BODY_CHARS, PROTECTED, add, live_version, merge};

pub(in crate::store) use write::{
    guard_protected, guard_protected_lease, may_read_audience, may_write, write_links,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Memory {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub id: Option<i64>,
    pub key: Key,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub asserted_by: Option<Pen>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub edited_by: Option<Pen>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub owner: Option<Pen>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "is_public")]
    pub audience: Audience,
    /// A writer-declared deadline (`YYYY-MM-DD HH:MM:SS`, UTC). Past it the row is
    /// gone to every reader and the sweep purges it: no version, no tombstone.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub keep_until: Option<String>,
    /// The record shelf row (`record.id`) this memory was promoted from (#258). A plain stamp,
    /// not an edge: it outlives the record's prune and is never touched by `links::reparse`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub from_record: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub recheck_by: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recheck_due: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub visits: i64,
    #[serde(default)]
    pub times_useful: i64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub version: Option<i64>,
}

fn is_public(a: &Audience) -> bool {
    a.is_public()
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub key: Option<Key>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub source: Option<String>,
    pub asserted_by: Option<Pen>,
    pub acted_by: Option<Pen>,
    pub origin: Option<String>,
    pub tags: Option<Vec<String>>,
    pub private: Option<bool>,
    pub audience: Option<Audience>,
    /// The writer-declared deadline (`YYYY-MM-DD HH:MM:SS`, UTC). `None` keeps the
    /// stored one; an empty string clears it. Extending is re-asserting.
    pub keep_until: Option<String>,
    pub from_record: Option<i64>,
    pub recheck_by: Option<String>,
    pub force: bool,
    pub version_note: Option<String>,
    pub expected_version: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergeOutcome {
    pub key: Key,
    pub created: bool,
    pub queued: bool,
    pub body_chars: usize,
    pub links: Vec<String>,
    pub conflict: Option<i64>,
    /// Advisory, never a refusal: `None` means the body is under every style threshold.
    pub style: Option<style::StyleHint>,
    /// The promoter's record stamp carried by the written row, when one is set (#258).
    pub from_record: Option<i64>,
}
