pub mod append;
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
pub mod kind;
pub mod links;
pub mod mail;
pub mod maintain;
pub mod pen;
pub mod project_memory;
pub mod record;
pub mod relation;
pub mod reminisce;
pub mod rename;
mod rules;
pub mod scope;
pub mod session;
pub mod shape;
pub mod short_term;
pub mod short_term_report;
pub mod short_term_vec;
pub mod slug;
pub mod snapshot;
pub mod stats;
pub mod style;
pub mod subject;
pub mod tags;
pub mod version;

mod fork;
mod memory;
mod pen_authority;
mod pen_life;
mod telemetry;
mod write;

use serde::{Deserialize, Serialize};

use crate::names::{Key, Pen};

pub use delete::delete;
pub use fork::{Seeded, load_tree_at_boot, seed_parent, set_parent};
pub use memory::{Summary, all, content_hash, get, get_by_id, keys, summaries};
pub use pen_authority::{Frozen, ensure_writable, freeze, is_frozen, unfreeze};
pub use pen_life::{Minted, Whois, ensure_name_uniqueness, may_act_as, mint, whois};
pub use telemetry::{UsefulSweep, record_useful, record_useful_many, record_visit};
pub use write::{MAX_BODY_CHARS, PROTECTED, add, live_version, merge};

pub(in crate::store) use write::{guard_protected, guard_protected_lease, may_write, write_links};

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
    pub origin: Option<String>,
    /// A writer-declared deadline (`YYYY-MM-DD HH:MM:SS`, UTC). Past it the row is
    /// gone to every reader and the sweep purges it: no version, no tombstone.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub keep_until: Option<String>,
    /// The record shelf row (`record.id`) this memory was promoted from (#258). A plain stamp,
    /// not an edge: it outlives the record's prune and is never touched by `links::reparse`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub from_record: Option<i64>,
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
    /// Subject (identity) key: the subject's key, or the memory key for a legacy null row.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub subject_key: Option<String>,
    /// Subject id, or null on a legacy (unbackfilled) row.
    #[serde(default)]
    pub subject_id: Option<i64>,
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
    /// The writer-declared deadline (`YYYY-MM-DD HH:MM:SS`, UTC). `None` keeps the
    /// stored one; an empty string clears it. Extending is re-asserting.
    pub keep_until: Option<String>,
    pub from_record: Option<i64>,
    pub force: bool,
    pub version_note: Option<String>,
    pub expected_version: Option<i64>,
    pub subject_key: Option<String>,
    pub subject_id: Option<i64>,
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
    pub subject_id: Option<i64>,
    pub subject_key: Option<String>,
    pub subject_created: bool,
    pub embedding: Option<Vec<f32>>,
    pub subject_match: Option<subject::filing::Match>,
}
