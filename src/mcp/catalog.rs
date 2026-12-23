//! The one table: every MCP tool, its REST group, and whether it is on the core surface.
//!
//! A tool name used to live in four places (`TOOLS`, `CORE_TOOLS`, the core-surface filter
//! and `group_of`), kept in agreement by a test whose whole job was to catch them
//! disagreeing. Membership is a fact about a tool, so it is stated once, per tool.

/// One row of [`TOOLS`]. `group` is the REST shelf (`/api/<group>`); `core` puts the tool on
/// the `/mcp/core` hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub group: &'static str,
    pub core: bool,
}

impl ToolSpec {
    const fn new(name: &'static str, group: &'static str, core: bool) -> Self {
        Self { name, group, core }
    }
}

/// Source order is the order the core surface advertises, so keep rows where they are.
pub const TOOLS: &[ToolSpec] = &[
    ToolSpec::new("tool_sets", "core", true),
    ToolSpec::new("whoami", "core", true),
    ToolSpec::new("memory_unowned", "hygiene", false),
    ToolSpec::new("whois", "identity", false),
    ToolSpec::new("who_can", "identity", false),
    ToolSpec::new("pen_freeze", "identity", false),
    ToolSpec::new("pen_unfreeze", "identity", false),
    ToolSpec::new("pen_mint", "identity", false),
    ToolSpec::new("pen_rotate", "identity", false),
    ToolSpec::new("pen_lend", "identity", false),
    ToolSpec::new("sudo", "identity", false),
    ToolSpec::new("sudo_pass", "identity", false),
    ToolSpec::new("sudo_release", "identity", false),
    ToolSpec::new("sudo_sessions", "identity", false),
    ToolSpec::new("memory_upsert", "core", true),
    ToolSpec::new("memory_append", "hygiene", false),
    ToolSpec::new("memory_delete", "core", true),
    ToolSpec::new("memory_history_erase", "hygiene", false),
    ToolSpec::new("memory_history_search", "hygiene", false),
    ToolSpec::new("memory_merge", "hygiene", false),
    ToolSpec::new("memory_rename", "hygiene", false),
    ToolSpec::new("memory_fold", "hygiene", false),
    ToolSpec::new("memory_split", "hygiene", false),
    ToolSpec::new("memory_rebalance", "hygiene", false),
    ToolSpec::new("memory_adopt", "hygiene", false),
    ToolSpec::new("memory_search", "core", true),
    ToolSpec::new("reminisce", "core", true),
    ToolSpec::new("semantic_search", "hygiene", false),
    ToolSpec::new("memory_get", "core", true),
    ToolSpec::new("memory_history", "core", true),
    ToolSpec::new("memory_backlinks", "core", true),
    ToolSpec::new("memory_dangling", "hygiene", false),
    ToolSpec::new("memory_upvote", "core", true),
    ToolSpec::new("memory_stats", "core", true),
    ToolSpec::new("memory_health", "hygiene", false),
    ToolSpec::new("memory_garbage", "hygiene", false),
    ToolSpec::new("memory_style", "hygiene", false),
    ToolSpec::new("memory_dupes", "hygiene", false),
    ToolSpec::new("memory_tag_collisions", "hygiene", false),
    ToolSpec::new("memory_tags_merge", "hygiene", false),
    ToolSpec::new("memory_triage", "hygiene", false),
    ToolSpec::new("memory_triage_list", "hygiene", false),
    ToolSpec::new("memory_reembed", "hygiene", false),
    ToolSpec::new("memory_reparse", "hygiene", false),
    ToolSpec::new("memory_recheck", "hygiene", false),
    ToolSpec::new("memory_edge", "hygiene", false),
    ToolSpec::new("memory_edges", "hygiene", false),
    ToolSpec::new("memory_recheck_due", "hygiene", false),
    ToolSpec::new("memory_contradictions", "hygiene", false),
    ToolSpec::new("memory_diff", "hygiene", false),
    ToolSpec::new("project_upsert", "core", true),
    ToolSpec::new("project_get", "core", true),
    ToolSpec::new("project_list", "core", true),
    ToolSpec::new("config_get", "config", false),
    ToolSpec::new("config_set", "config", false),
    ToolSpec::new("config_define", "config", false),
    ToolSpec::new("config_list", "config", false),
    ToolSpec::new("config_unset", "config", false),
    ToolSpec::new("claim_acquire", "claim", false),
    ToolSpec::new("claim_release", "claim", false),
    ToolSpec::new("claim_list", "claim", false),
    ToolSpec::new("mail_send", "core", true),
    ToolSpec::new("mail_index", "core", true),
    ToolSpec::new("mail_next", "core", true),
    ToolSpec::new("mail_get", "core", true),
    ToolSpec::new("mail_search", "core", true),
    ToolSpec::new("mail_prune", "mail", false),
    ToolSpec::new("channel_list", "core", true),
    ToolSpec::new("channel_send", "core", true),
    ToolSpec::new("channel_history", "core", true),
    ToolSpec::new("channel_fetch", "core", true),
    ToolSpec::new("channel_present", "channel", false),
    ToolSpec::new("channel_invite", "channel", false),
    ToolSpec::new("channel_breach", "channel", false),
    ToolSpec::new("channel_join", "channel", false),
    ToolSpec::new("channel_leave", "channel", false),
    ToolSpec::new("channel_wait", "channel", false),
    ToolSpec::new("channel_members", "channel", false),
    ToolSpec::new("channel_create", "channel", false),
    ToolSpec::new("channel_set_gate", "channel", false),
    ToolSpec::new("channel_events", "channel", false),
    ToolSpec::new("channel_set_retention", "channel", false),
    ToolSpec::new("channel_prune", "channel", false),
    ToolSpec::new("record_append", "core", true),
    ToolSpec::new("record_observe", "core", true),
    ToolSpec::new("record_close", "core", true),
    ToolSpec::new("record_latest", "core", true),
    ToolSpec::new("record_search", "core", true),
    ToolSpec::new("record_list", "record", false),
    ToolSpec::new("record_digest", "record", false),
    ToolSpec::new("record_prune", "record", false),
    ToolSpec::new("learn", "core", true),
    ToolSpec::new("forget", "core", true),
    ToolSpec::new("mail_surrogate_grant", "mail", false),
    ToolSpec::new("mail_surrogate_revoke", "mail", false),
    ToolSpec::new("mail_surrogate_list", "mail", false),
    ToolSpec::new("short_term_claim", "core", true),
    ToolSpec::new("short_term_group_pull", "core", true),
    ToolSpec::new("short_term_group_peek", "core", true),
    ToolSpec::new("short_term_group", "core", true),
    ToolSpec::new("short_term_neighbours", "core", true),
    ToolSpec::new("short_term_receipt", "core", true),
    ToolSpec::new("short_term_list", "core", true),
    ToolSpec::new("short_term_forget", "core", true),
    ToolSpec::new("short_term_report", "core", true),
];

pub fn spec(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

pub fn is_core(name: &str) -> bool {
    spec(name).is_some_and(|spec| spec.core)
}

pub fn core_tools() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().filter(|spec| spec.core).map(|spec| spec.name)
}

pub fn core_count() -> usize {
    TOOLS.iter().filter(|spec| spec.core).count()
}

pub(crate) fn group_of(name: &str) -> &'static str {
    spec(name)
        .expect("every route and every advertised tool is a row of TOOLS")
        .group
}

/// One named, loadable slice of the catalog (#417). The core menu and every set live in this
/// table beside [`TOOLS`]: a tool added without a home fails the exhaustiveness test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSet {
    pub name: &'static str,
    pub note: &'static str,
    pub tools: &'static [&'static str],
}

impl ToolSet {
    const fn new(name: &'static str, note: &'static str, tools: &'static [&'static str]) -> Self {
        Self { name, note, tools }
    }
}

/// The tools served by default when a client asks for the core menu (~11 definitions).
pub const CORE_SET: ToolSet = ToolSet::new(
    "core",
    "the always-served hot path; load a named set with tool_load when you need more",
    &[
        "memory_get",
        "memory_search",
        "memory_append",
        "memory_upsert",
        "memory_upvote",
        "memory_health",
        "memory_dangling",
        "memory_stats",
        "channel_send",
        "mail_send",
        "tool_sets",
    ],
);

pub const SETS: &[ToolSet] = &[
    ToolSet::new(
        "memory_admin",
        "maintenance and repair of existing memories: history, merge, split, hygiene finders",
        &[
            "memory_unowned",
            "memory_delete",
            "memory_history_erase",
            "memory_history_search",
            "memory_merge",
            "memory_rename",
            "memory_fold",
            "memory_split",
            "memory_rebalance",
            "memory_adopt",
            "memory_history",
            "memory_backlinks",
            "memory_garbage",
            "memory_style",
            "memory_dupes",
            "memory_tag_collisions",
            "memory_tags_merge",
            "memory_triage",
            "memory_triage_list",
            "memory_reembed",
            "memory_reparse",
            "memory_recheck",
            "memory_edge",
            "memory_edges",
            "memory_recheck_due",
            "memory_contradictions",
            "memory_diff",
        ],
    ),
    ToolSet::new(
        "channels",
        "rooms: history, fetch, membership, gates, retention beyond sending a message",
        &[
            "channel_list",
            "channel_history",
            "channel_fetch",
            "channel_present",
            "channel_invite",
            "channel_breach",
            "channel_join",
            "channel_leave",
            "channel_wait",
            "channel_members",
            "channel_create",
            "channel_set_gate",
            "channel_events",
            "channel_set_retention",
            "channel_prune",
        ],
    ),
    ToolSet::new(
        "short_term",
        "provisional short-term queue: groups, claims, neighbours, receipts, reports",
        &[
            "short_term_claim",
            "short_term_group_pull",
            "short_term_group_peek",
            "short_term_group",
            "short_term_neighbours",
            "short_term_receipt",
            "short_term_list",
            "short_term_forget",
            "short_term_report",
        ],
    ),
    ToolSet::new(
        "mail",
        "the letter queue: index, next, get, search, prune and surrogate grants",
        &[
            "mail_index",
            "mail_next",
            "mail_get",
            "mail_search",
            "mail_prune",
            "mail_surrogate_grant",
            "mail_surrogate_revoke",
            "mail_surrogate_list",
        ],
    ),
    ToolSet::new(
        "record",
        "the occurrence shelf: append, observe, close, latest, search, list, digest, prune",
        &[
            "record_append",
            "record_observe",
            "record_close",
            "record_latest",
            "record_search",
            "record_list",
            "record_digest",
            "record_prune",
        ],
    ),
    ToolSet::new(
        "config",
        "stored configuration items and their audiences",
        &[
            "config_get",
            "config_set",
            "config_define",
            "config_list",
            "config_unset",
        ],
    ),
    ToolSet::new(
        "project",
        "projects: upsert, get with preload, list",
        &["project_upsert", "project_get", "project_list"],
    ),
    ToolSet::new(
        "pen",
        "pen lifecycle: mint, rotate, lend, freeze, unfreeze",
        &[
            "pen_freeze",
            "pen_unfreeze",
            "pen_mint",
            "pen_rotate",
            "pen_lend",
        ],
    ),
    ToolSet::new(
        "who",
        "identity and relationship questions: whoami, whois, who_can",
        &["whoami", "whois", "who_can"],
    ),
    ToolSet::new(
        "claim",
        "exclusive claims: acquire, list, release",
        &["claim_acquire", "claim_release", "claim_list"],
    ),
    ToolSet::new(
        "sudo",
        "elevated identity sessions: sudo, pass, release, sessions",
        &["sudo", "sudo_pass", "sudo_release", "sudo_sessions"],
    ),
    ToolSet::new(
        "archive",
        "long-term archive memory: learn, forget, reminisce, semantic_search",
        &["reminisce", "semantic_search", "learn", "forget"],
    ),
];

/// Every classification bucket in wire order: core first, then the named sets.
pub fn tool_sets() -> impl Iterator<Item = &'static ToolSet> {
    std::iter::once(&CORE_SET).chain(SETS.iter())
}

/// The JSON answer of the `tool_sets` index tool: core names, named sets, and one-line notes.
pub fn tool_sets_json() -> serde_json::Value {
    let mut sets = serde_json::Map::new();
    let mut notes = serde_json::Map::new();
    for set in SETS {
        sets.insert(set.name.to_string(), serde_json::json!(set.tools));
        notes.insert(set.name.to_string(), serde_json::json!(set.note));
    }
    serde_json::json!({
        "core": CORE_SET.tools,
        "sets": sets,
        "notes": notes,
        "note": CORE_SET.note,
    })
}

/// Members of one named set (or the core menu), for callers that validate a load.
pub fn set_tools(name: &str) -> Option<&'static [&'static str]> {
    tool_sets()
        .find(|set| set.name == name)
        .map(|set| set.tools)
}
