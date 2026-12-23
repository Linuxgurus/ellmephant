pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub tool: &'static str,
}

pub const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/tool_sets",
        tool: "tool_sets",
    },
    Route {
        method: "GET",
        path: "/whoami",
        tool: "whoami",
    },
    Route {
        method: "GET",
        path: "/whois/{pen}",
        tool: "whois",
    },
    Route {
        method: "GET",
        path: "/who_can",
        tool: "who_can",
    },
    Route {
        method: "POST",
        path: "/pen/freeze",
        tool: "pen_freeze",
    },
    Route {
        method: "POST",
        path: "/pen/unfreeze",
        tool: "pen_unfreeze",
    },
    Route {
        method: "POST",
        path: "/pen/mint",
        tool: "pen_mint",
    },
    Route {
        method: "POST",
        path: "/pen/rotate",
        tool: "pen_rotate",
    },
    Route {
        method: "POST",
        path: "/pen/lend",
        tool: "pen_lend",
    },
    Route {
        method: "POST",
        path: "/sudo",
        tool: "sudo",
    },
    Route {
        method: "POST",
        path: "/sudo/pass",
        tool: "sudo_pass",
    },
    Route {
        method: "POST",
        path: "/sudo/release",
        tool: "sudo_release",
    },
    Route {
        method: "GET",
        path: "/sudo/sessions",
        tool: "sudo_sessions",
    },
    Route {
        method: "POST",
        path: "/memory",
        tool: "memory_upsert",
    },
    Route {
        method: "DELETE",
        path: "/memory/{key}",
        tool: "memory_delete",
    },
    Route {
        method: "DELETE",
        path: "/history",
        tool: "memory_history_erase",
    },
    Route {
        method: "GET",
        path: "/history/search",
        tool: "memory_history_search",
    },
    Route {
        method: "GET",
        path: "/unowned",
        tool: "memory_unowned",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/merge",
        tool: "memory_merge",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/rename",
        tool: "memory_rename",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/append",
        tool: "memory_append",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/fold",
        tool: "memory_fold",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/split",
        tool: "memory_split",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/rebalance",
        tool: "memory_rebalance",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/adopt",
        tool: "memory_adopt",
    },
    Route {
        method: "GET",
        path: "/search",
        tool: "memory_search",
    },
    Route {
        method: "GET",
        path: "/reminisce",
        tool: "reminisce",
    },
    Route {
        method: "GET",
        path: "/semantic",
        tool: "semantic_search",
    },
    Route {
        method: "GET",
        path: "/memory/{key}",
        tool: "memory_get",
    },
    Route {
        method: "GET",
        path: "/history",
        tool: "memory_history",
    },
    Route {
        method: "GET",
        path: "/memory/{key}/backlinks",
        tool: "memory_backlinks",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/recheck",
        tool: "memory_recheck",
    },
    Route {
        method: "GET",
        path: "/memory/{key}/diff",
        tool: "memory_diff",
    },
    Route {
        method: "POST",
        path: "/edge",
        tool: "memory_edge",
    },
    Route {
        method: "GET",
        path: "/edge",
        tool: "memory_edges",
    },
    Route {
        method: "GET",
        path: "/recheck/due",
        tool: "memory_recheck_due",
    },
    Route {
        method: "GET",
        path: "/contradictions",
        tool: "memory_contradictions",
    },
    Route {
        method: "GET",
        path: "/dangling",
        tool: "memory_dangling",
    },
    Route {
        method: "POST",
        path: "/memory/{key}/upvote",
        tool: "memory_upvote",
    },
    Route {
        method: "GET",
        path: "/stats",
        tool: "memory_stats",
    },
    Route {
        method: "GET",
        path: "/memory-health",
        tool: "memory_health",
    },
    Route {
        method: "GET",
        path: "/dupes",
        tool: "memory_dupes",
    },
    Route {
        method: "GET",
        path: "/garbage",
        tool: "memory_garbage",
    },
    Route {
        method: "POST",
        path: "/triage",
        tool: "memory_triage",
    },
    Route {
        method: "GET",
        path: "/triage",
        tool: "memory_triage_list",
    },
    Route {
        method: "GET",
        path: "/tags/collisions",
        tool: "memory_tag_collisions",
    },
    Route {
        method: "POST",
        path: "/tags/merge",
        tool: "memory_tags_merge",
    },
    Route {
        method: "GET",
        path: "/style",
        tool: "memory_style",
    },
    Route {
        method: "POST",
        path: "/reembed",
        tool: "memory_reembed",
    },
    Route {
        method: "POST",
        path: "/reparse",
        tool: "memory_reparse",
    },
    Route {
        method: "POST",
        path: "/project",
        tool: "project_upsert",
    },
    Route {
        method: "GET",
        path: "/project/{key}",
        tool: "project_get",
    },
    Route {
        method: "GET",
        path: "/projects",
        tool: "project_list",
    },
    Route {
        method: "GET",
        path: "/config",
        tool: "config_list",
    },
    Route {
        method: "POST",
        path: "/config",
        tool: "config_define",
    },
    Route {
        method: "GET",
        path: "/config/{key}",
        tool: "config_get",
    },
    Route {
        method: "POST",
        path: "/config/{key}",
        tool: "config_set",
    },
    Route {
        method: "DELETE",
        path: "/config/{key}",
        tool: "config_unset",
    },
    Route {
        method: "POST",
        path: "/claim",
        tool: "claim_acquire",
    },
    Route {
        method: "POST",
        path: "/claim/{key}/release",
        tool: "claim_release",
    },
    Route {
        method: "GET",
        path: "/claim",
        tool: "claim_list",
    },
    Route {
        method: "POST",
        path: "/mail",
        tool: "mail_send",
    },
    Route {
        method: "GET",
        path: "/mail",
        tool: "mail_index",
    },
    Route {
        method: "GET",
        path: "/mail/next",
        tool: "mail_next",
    },
    Route {
        method: "GET",
        path: "/mail/search",
        tool: "mail_search",
    },
    Route {
        method: "GET",
        path: "/mail/{seq}",
        tool: "mail_get",
    },
    Route {
        method: "POST",
        path: "/mail/prune",
        tool: "mail_prune",
    },
    Route {
        method: "POST",
        path: "/mail/surrogate/grant",
        tool: "mail_surrogate_grant",
    },
    Route {
        method: "POST",
        path: "/mail/surrogate/revoke",
        tool: "mail_surrogate_revoke",
    },
    Route {
        method: "GET",
        path: "/mail/surrogate",
        tool: "mail_surrogate_list",
    },
    Route {
        method: "GET",
        path: "/channels",
        tool: "channel_list",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/messages",
        tool: "channel_send",
    },
    Route {
        method: "GET",
        path: "/channels/{channel}/messages",
        tool: "channel_history",
    },
    Route {
        method: "POST",
        path: "/channels/fetch",
        tool: "channel_fetch",
    },
    Route {
        method: "POST",
        path: "/channels/present",
        tool: "channel_present",
    },
    Route {
        method: "GET",
        path: "/channels/breach",
        tool: "channel_breach",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/join",
        tool: "channel_join",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/leave",
        tool: "channel_leave",
    },
    Route {
        method: "GET",
        path: "/channels/wait",
        tool: "channel_wait",
    },
    Route {
        method: "GET",
        path: "/channels/{channel}/members",
        tool: "channel_members",
    },
    Route {
        method: "POST",
        path: "/channels",
        tool: "channel_create",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/gate",
        tool: "channel_set_gate",
    },
    Route {
        method: "GET",
        path: "/channels/{channel}/events",
        tool: "channel_events",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/retention",
        tool: "channel_set_retention",
    },
    Route {
        method: "POST",
        path: "/channels/prune",
        tool: "channel_prune",
    },
    Route {
        method: "POST",
        path: "/channels/{channel}/invite",
        tool: "channel_invite",
    },
    Route {
        method: "POST",
        path: "/record",
        tool: "record_append",
    },
    Route {
        method: "POST",
        path: "/record/observe",
        tool: "record_observe",
    },
    Route {
        method: "POST",
        path: "/record/close",
        tool: "record_close",
    },
    Route {
        method: "GET",
        path: "/record",
        tool: "record_list",
    },
    Route {
        method: "GET",
        path: "/record/search",
        tool: "record_search",
    },
    Route {
        method: "GET",
        path: "/record/latest",
        tool: "record_latest",
    },
    Route {
        method: "POST",
        path: "/record/digest",
        tool: "record_digest",
    },
    Route {
        method: "POST",
        path: "/record/prune",
        tool: "record_prune",
    },
    Route {
        method: "GET",
        path: "/short-term",
        tool: "short_term_list",
    },
    Route {
        method: "POST",
        path: "/short-term/claim",
        tool: "short_term_claim",
    },
    Route {
        method: "POST",
        path: "/short-term/group/pull",
        tool: "short_term_group_pull",
    },
    Route {
        method: "GET",
        path: "/short-term/group/peek",
        tool: "short_term_group_peek",
    },
    Route {
        method: "GET",
        path: "/short-term/group",
        tool: "short_term_group",
    },
    Route {
        method: "GET",
        path: "/short-term/neighbours",
        tool: "short_term_neighbours",
    },
    Route {
        method: "POST",
        path: "/short-term/receipt",
        tool: "short_term_receipt",
    },
    Route {
        method: "GET",
        path: "/short-term/report",
        tool: "short_term_report",
    },
    Route {
        method: "POST",
        path: "/learn",
        tool: "learn",
    },
    Route {
        method: "POST",
        path: "/forget",
        tool: "forget",
    },
    Route {
        method: "POST",
        path: "/short-term/forget",
        tool: "short_term_forget",
    },
];
