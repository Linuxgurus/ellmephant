use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{ServerHandler, ServiceExt, schemars, tool_handler};
use serde::Deserialize;

use crate::config::{Config, Paths};
use crate::error::Error;
use crate::model;
use crate::search::{Bundle, MatchMode};
use crate::store::session::Session;
use crate::store::{self, project};

pub(crate) const SERVER_NAME: &str = "ellmephant";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Full,
    Core,
}

#[derive(Debug, Clone)]
pub(crate) struct ToolCard {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub annotations: serde_json::Value,
}

pub(crate) fn instructions() -> &'static str {
    INSTRUCTIONS
}

pub(crate) fn tool_catalog() -> Vec<ToolCard> {
    MemoryServer::tool_router()
        .list_all()
        .into_iter()
        .map(|tool| ToolCard {
            name: tool.name.to_string(),
            description: tool
                .description
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            input_schema: serde_json::Value::Object((*tool.input_schema).clone()),
            annotations: tool
                .annotations
                .as_ref()
                .and_then(|a| serde_json::to_value(a).ok())
                .unwrap_or(serde_json::Value::Null),
        })
        .collect()
}

const INSTRUCTIONS: &str = "ellmephant = Memory storage in smart-caveman style — big words in, \
small words out; drop filler, articles, glue. List-shaped reads return a positional table: a \
`cols` header names the fields, rows are bare arrays. Curation is part of the job, not an extra: \
when a memory shapes your task, `memory_upvote` it — the store's own rankings ride on your votes. \
A project is an activity over time — a container you can stand inside: \
`project_upsert` writes one, `project_get` reads one with its `preload`, `project_list` \
shows them all; a memory JOINS a project by carrying the `prj:<key>` TAG (search it — intersect \
with a topic tag to narrow to one facet) and POINTS at one \
from its body with `[[prj:key]]` (a bare `[[key]]` is a memory; keys are plain names, and the two \
tables may share one). \
Tool descriptions are the spec.";

impl MemoryServer {
    pub(crate) fn tool_router() -> rmcp::handler::server::router::tool::ToolRouter<Self> {
        let mut router = Self::channel_tool_router();
        router.merge(Self::claim_tool_router());
        router.merge(Self::consistency_tool_router());
        router.merge(Self::mail_tool_router());
        router.merge(Self::pen_tool_router());
        router.merge(Self::project_tool_router());
        router.merge(Self::read_tool_router());
        router.merge(Self::record_tool_router());
        router.merge(Self::short_term_tool_router());
        router.merge(Self::write_tool_router());
        router
    }
}

#[tool_handler(router = Self::tool_router())]
impl ServerHandler for MemoryServer {
    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<rmcp::model::ListToolsResult, rmcp::ErrorData> {
        let mut tools = Self::tool_router().list_all();
        if self.surface == Surface::Core {
            tools.retain(|tool| is_core(tool.name.as_ref()));
        }
        Ok(rmcp::model::ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE),
            tools,
            meta: None,
            next_cursor: None,
            ttl_ms: None,
            cache_scope: None,
        })
    }

    fn get_info(&self) -> ServerConfig {
        let instructions = if self.surface == Surface::Core {
            format!(
                "{INSTRUCTIONS}\n\nCORE SURFACE: this door advertises the hot path only. The rest \
                 (hygiene, identity, admin, repair) is REST-only: GET /api for the map — each op's \
                 group, method, path and hints; `GET /api/<group>` for one shelf; `?full=true` for \
                 argument schemas. The expanded door is /mcp."
            )
        } else {
            INSTRUCTIONS.to_string()
        };
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, crate::VERSION))
            .with_instructions(instructions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_no_tool_twice() {
        let mut seen = std::collections::BTreeSet::new();
        for spec in TOOLS {
            assert!(seen.insert(spec.name), "TOOLS names {} twice", spec.name);
        }
    }

    #[test]
    fn core_is_a_minority_of_every_tool() {
        assert!(
            core_count() < TOOLS.len() / 2,
            "core is {} of {} — not a hot path",
            core_count(),
            TOOLS.len()
        );
    }

    #[test]
    fn the_composed_router_carries_exactly_tools() {
        let mut served: Vec<String> = MemoryServer::tool_router()
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        served.sort();
        let mut expected: Vec<String> = TOOLS.iter().map(|t| t.name.to_string()).collect();
        expected.sort();
        assert_eq!(
            served, expected,
            "the composed router and `TOOLS` disagree — a group router is missing from the merge in \
             `MemoryServer::tool_router`, or a `#[tool]` was added without its row in `TOOLS`"
        );
    }

    /// `core_tools()` is the public replacement for the removed `CORE_TOOLS`; it has no call
    /// sites in the tree, so this is the only thing keeping it honest against the table.
    #[test]
    fn core_tools_are_the_core_rows() {
        let names: Vec<&str> = core_tools().collect();
        assert_eq!(names.len(), core_count());
        for name in &names {
            assert!(
                is_core(name),
                "{name} is in core_tools() but is_core says no"
            );
        }
        for spec in TOOLS.iter().filter(|spec| spec.core) {
            assert!(
                names.contains(&spec.name),
                "{} is a core row but core_tools() omits it",
                spec.name
            );
        }
    }

    #[test]
    fn every_tool_has_exactly_one_home_in_the_menu_classification() {
        let mut seen = std::collections::BTreeSet::new();
        for set in tool_sets() {
            assert!(!set.note.is_empty(), "set {} has no note", set.name);
            for name in set.tools {
                assert!(
                    TOOLS.iter().any(|spec| spec.name == *name),
                    "set {} names `{name}`, which is not in TOOLS",
                    set.name
                );
                assert!(
                    seen.insert(*name),
                    "`{name}` appears in more than one bucket of the tool classification"
                );
            }
        }
        for spec in TOOLS {
            assert!(
                seen.contains(spec.name),
                "`{}` is in TOOLS but in no core/set bucket — give it a home",
                spec.name
            );
        }
    }

    #[test]
    fn tool_sets_index_reports_core_sets_and_notes() {
        let json = tool_sets_json();
        let core: Vec<&str> = json["core"]
            .as_array()
            .expect("core array")
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(core.contains(&"tool_sets"));
        assert_eq!(core, CORE_SET.tools);
        for set in SETS {
            assert_eq!(
                json["sets"][set.name],
                serde_json::json!(set.tools),
                "set {} missing from tool_sets JSON",
                set.name
            );
            assert_eq!(json["notes"][set.name], set.note);
        }
        assert_eq!(set_tools("channels"), Some(set_tools("channels").unwrap()));
        assert_eq!(set_tools("nope"), None);
    }

    /// #317: the catalogue must not name an instrument the binary no longer has. `mail_ack`
    /// and a mail cursor were dropped with migration 0046 (#283); a description that still
    /// promises them makes an agent report a consequence that cannot happen.
    #[test]
    fn a_removed_instrument_is_not_still_described() {
        for tool in MemoryServer::tool_router().list_all() {
            let desc = tool.description.as_deref().unwrap_or("");
            assert!(
                !desc.contains("mail_ack"),
                "{} still advertises the removed `mail_ack`",
                tool.name
            );
            assert!(
                !desc.contains("as its cursor"),
                "{} still calls `seq` a cursor",
                tool.name
            );
        }
    }

    #[test]
    fn every_tool_has_an_api_group() {
        let groups: std::collections::BTreeSet<&str> =
            TOOLS.iter().map(|spec| spec.group).collect();
        assert_eq!(
            groups,
            [
                "channel", "claim", "config", "core", "hygiene", "identity", "mail", "record"
            ]
            .into_iter()
            .collect(),
            "a new tool needs a group, and an empty group is a stale arm"
        );
        for spec in TOOLS {
            assert_eq!(
                spec.group == "core",
                spec.core,
                "{} is on the core surface and must sit on the core shelf",
                spec.name
            );
        }
    }

    // The composed router is the subject of the tests below. These lookups name it once so a
    // failure quotes the tool rather than an index, and so each test asserts one kind of claim.
    fn catalogue() -> Vec<rmcp::model::Tool> {
        MemoryServer::tool_router().list_all()
    }

    fn tool<'a>(tools: &'a [rmcp::model::Tool], name: &str) -> &'a rmcp::model::Tool {
        tools
            .iter()
            .find(|t| t.name.as_ref() == name)
            .unwrap_or_else(|| panic!("tool {name:?} is not on the router"))
    }

    fn ann<'a>(tools: &'a [rmcp::model::Tool], name: &str) -> &'a rmcp::model::ToolAnnotations {
        tool(tools, name)
            .annotations
            .as_ref()
            .unwrap_or_else(|| panic!("{name} carries no annotations"))
    }

    fn props<'a>(
        tools: &'a [rmcp::model::Tool],
        name: &str,
    ) -> &'a serde_json::Map<String, serde_json::Value> {
        tool(tools, name)
            .input_schema
            .get("properties")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("{name} schema has no properties"))
    }

    fn one_of<'a>(
        tools: &'a [rmcp::model::Tool],
        name: &str,
        def: &str,
    ) -> &'a Vec<serde_json::Value> {
        tool(tools, name)
            .input_schema
            .get("$defs")
            .and_then(|d| d.get(def))
            .and_then(|f| f.get("oneOf"))
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("{name} schema has no {def} enum"))
    }

    #[test]
    fn the_router_serves_every_catalogued_tool() {
        let tools = catalogue();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        for expected in TOOLS {
            assert!(
                names.contains(&expected.name),
                "missing {:?}: {names:?}",
                expected.name
            );
        }
    }

    #[test]
    fn annotations_mark_what_reads_and_what_destroys() {
        let tools = catalogue();
        for name in [
            "memory_search",
            "memory_get",
            "memory_backlinks",
            "memory_stats",
            "memory_health",
            "memory_dupes",
        ] {
            assert_eq!(
                ann(&tools, name).read_only_hint,
                Some(true),
                "{name} must be read-only"
            );
        }
        assert_eq!(ann(&tools, "memory_delete").destructive_hint, Some(true));
        assert_eq!(ann(&tools, "memory_delete").read_only_hint, Some(false));
        assert_eq!(ann(&tools, "memory_upvote").read_only_hint, Some(false));
        assert_eq!(ann(&tools, "memory_upvote").destructive_hint, Some(false));
        assert_eq!(ann(&tools, "memory_upsert").idempotent_hint, Some(true));
        assert_eq!(ann(&tools, "memory_reembed").read_only_hint, Some(false));
        assert_eq!(ann(&tools, "memory_reembed").destructive_hint, Some(false));
        assert_eq!(ann(&tools, "memory_reembed").idempotent_hint, Some(true));
    }

    #[test]
    fn the_descriptions_carry_the_write_law() {
        let tools = catalogue();
        let upsert = tool(&tools, "memory_upsert")
            .description
            .clone()
            .expect("description");
        assert!(
            upsert.to_lowercase().contains("tightly scoped subject"),
            "{upsert}"
        );
        assert!(upsert.to_lowercase().contains("merge"), "{upsert}");
        assert!(upsert.to_lowercase().contains("before saving"), "{upsert}");
        assert!(upsert.to_lowercase().contains("split"), "{upsert}");
        assert!(
            !upsert.to_lowercase().contains("deepen the topic"),
            "{upsert}"
        );
        assert!(!upsert.to_lowercase().contains("never grow"), "{upsert}");

        for (name, must) in [
            ("memory_append", "tightly scoped subject"),
            ("memory_merge", "same tightly scoped subject"),
            ("memory_fold", "same tightly scoped subject"),
        ] {
            let d = tool(&tools, name).description.clone().expect("description");
            assert!(d.to_lowercase().contains(must), "{name}: {d}");
        }
        let append = tool(&tools, "memory_append")
            .description
            .clone()
            .expect("description");
        assert!(
            !append.to_lowercase().contains("cheap verb"),
            "the old cheap-verb wording is back: {append}"
        );
        assert!(
            !append.to_lowercase().contains("continue a subject"),
            "the old continue-a-subject wording is back: {append}"
        );
        let merge = tool(&tools, "memory_merge")
            .description
            .clone()
            .expect("description");
        assert!(
            merge.to_lowercase().contains("never concatenate"),
            "{merge}"
        );
        let fold = tool(&tools, "memory_fold")
            .description
            .clone()
            .expect("description");
        assert!(
            fold.to_lowercase()
                .contains("not for growing a keeper into a page"),
            "{fold}"
        );

        let upvote = tool(&tools, "memory_upvote")
            .description
            .clone()
            .expect("description");
        assert!(
            upvote.to_lowercase().contains("shaped this task"),
            "{upvote}"
        );
        assert!(upvote.to_lowercase().contains("visit"), "{upvote}");
        assert!(
            !upvote.to_lowercase().contains("no flattery"),
            "the withholding brake is back: {upvote}"
        );
        assert!(upvote.to_lowercase().contains("under-voting"), "{upvote}");

        let get = tool(&tools, "memory_get")
            .description
            .clone()
            .expect("description");
        assert!(get.contains("memory_upvote"), "{get}");
        assert!(GET_NUDGE.contains("memory_upvote"), "{GET_NUDGE}");
        assert!(
            INSTRUCTIONS.contains("memory_upvote") && INSTRUCTIONS.contains("Curation"),
            "{INSTRUCTIONS}"
        );
    }

    #[test]
    fn the_schemas_expose_the_arguments_and_no_dead_fields() {
        let tools = catalogue();

        let upvote_props = props(&tools, "memory_upvote");
        assert!(upvote_props.contains_key("keys"), "{upvote_props:?}");
        assert!(!upvote_props.contains_key("key"), "{upvote_props:?}");

        let upsert = tool(&tools, "memory_upsert")
            .description
            .clone()
            .expect("description");
        let upsert_props = props(&tools, "memory_upsert");
        let source_desc = upsert_props
            .get("source")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .expect("source description");
        assert!(
            source_desc.to_lowercase().contains("proof"),
            "{source_desc}"
        );
        assert!(
            !upsert.contains("`source` ="),
            "field defs belong on the fields: {upsert}"
        );

        let start_desc = props(&tools, "project_upsert")
            .get("start_date")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .expect("start_date description")
            .to_lowercase();
        assert!(
            start_desc.contains("todo"),
            "the start_date description must state the derivation: {start_desc}"
        );
        assert!(
            start_desc.contains("never cleared"),
            "the start_date description must say it is never cleared: {start_desc}"
        );
        assert!(
            !start_desc.contains("stamped on first write"),
            "start_date is not stamped at creation time: {start_desc}"
        );

        let props = props(&tools, "memory_search");
        for gone in ["tag_match", "field", "match"] {
            assert!(
                !props.contains_key(gone),
                "memory_search must not expose {gone}: {props:?}"
            );
        }
        let mut searchable: Vec<&str> = props.keys().map(String::as_str).collect();
        searchable.sort();
        assert_eq!(
            searchable,
            [
                "created_after",
                "created_before",
                "expand",
                "fields",
                "in_preload",
                "k",
                "key",
                "key_prefix",
                "max_chars",
                "max_distance",
                "max_in_links",
                "max_out_links",
                "max_votes",
                "min_age_days",
                "min_chars",
                "min_in_links",
                "min_out_links",
                "min_votes",
                "mode",
                "never_edited",
                "never_voted",
                "orphans",
                "pattern",
                "query",
                "semantic_only",
                "status",
                "tags",
                "title",
                "untagged",
                "updated_after",
                "updated_before"
            ]
        );

        let mode_vals: Vec<&str> = one_of(&tools, "memory_search", "MatchModeParam")
            .iter()
            .filter_map(|v| v.get("const"))
            .filter_map(|v| v.as_str())
            .collect();
        for want in ["literal", "regex"] {
            assert!(
                mode_vals.contains(&want),
                "missing mode {want}: {mode_vals:?}"
            );
        }

        assert!(props.contains_key("fields"), "search must expose `fields`");
        let field_vals: Vec<&str> = one_of(&tools, "memory_search", "Field")
            .iter()
            .filter_map(|v| v.get("const"))
            .filter_map(|v| v.as_str())
            .collect();
        for want in ["key", "via", "title", "tags", "chars", "distance", "score"] {
            assert!(
                field_vals.contains(&want),
                "missing field {want}: {field_vals:?}"
            );
        }

        let search = tool(&tools, "memory_search")
            .description
            .clone()
            .expect("description");
        assert!(search.to_lowercase().contains("widen"), "{search}");
        assert!(
            !search.contains("min_chars") && !search.contains("max_chars"),
            "search desc must not restate field defs: {search}"
        );
    }

    #[test]
    fn the_instructions_point_at_the_tools_without_repeating_them() {
        let info = MemoryServer::new(memory_session()).get_info();
        let instructions = info.instructions.expect("instructions");
        assert!(
            instructions.to_lowercase().contains("tool descriptions"),
            "{instructions}"
        );
        assert!(
            instructions.to_lowercase().contains("smart-caveman"),
            "{instructions}"
        );
        assert!(
            !instructions.contains("one topic")
                && !instructions.contains("merge")
                && !instructions.contains("widen"),
            "instructions must not repeat tool law: {instructions}"
        );
    }

    fn memory_session() -> Session {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::from_root(dir.path());
        paths.ensure().expect("create store root");
        let cfg = Config::default();
        let spec = crate::model::Spec::from_config(&cfg, &paths);
        Session::open(paths, cfg, spec).expect("open store")
    }
}

#[cfg(test)]
mod miss_answer_tests {
    use super::{MemoryServer, OwnRowMiss};

    #[test]
    fn an_owner_hidden_by_its_own_audience_is_told_so() {
        match MemoryServer::own_row_miss("trap", "cline", "cline", "pen:james", false) {
            OwnRowMiss::ExcludedByItsAudience(msg) => {
                assert!(msg.contains("it is YOURS"), "{msg}");
                assert!(msg.contains("pen:james"), "and quotes the audience: {msg}");
                assert!(msg.contains("pen:cline"), "and names what to add: {msg}");
                assert!(
                    msg.contains("PROTECTED"),
                    "and names the OTHER gate on that write, so the advice is not a loop: {msg}"
                );
            }
            _ => panic!("expected the audience explanation"),
        }
    }

    #[test]
    fn an_owner_who_could_see_it_gets_a_divergence_not_an_audience_excuse() {
        match MemoryServer::own_row_miss("k", "cline", "cline", "pen:cline", true) {
            OwnRowMiss::Divergence(msg) => assert!(msg.contains("divergence"), "{msg}"),
            _ => panic!("the audience includes them; the cause must be the divergence"),
        }
    }

    #[test]
    fn someone_elses_row_is_never_explained_to_a_stranger() {
        assert!(matches!(
            MemoryServer::own_row_miss("k", "cline", "james", "pen:james", false),
            OwnRowMiss::NotYours
        ));
    }
}

pub mod catalog;
mod context;
mod params;
mod tools;
mod transport;

pub(crate) use catalog::group_of;
pub use catalog::{
    CORE_SET, SETS, TOOLS, ToolSet, ToolSpec, core_count, core_tools, is_core, set_tools, spec,
    tool_sets, tool_sets_json,
};
pub use params::*;
pub use transport::*;

pub(crate) fn json_ok(value: serde_json::Value) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
}
pub(crate) async fn upvote_sweep(
    server: &MemoryServer,
    reader: crate::store::audience::Reader,
    keys: Vec<crate::names::Key>,
) -> crate::error::Result<String> {
    if keys.is_empty() {
        return Err(Error::Invalid(
            "memory_upvote needs at least one key".into(),
        ));
    }
    let probe = keys.clone();
    let visible: Vec<crate::names::Key> = server
        .with_read("memory_upvote", reader, move |s| {
            Ok(probe
                .into_iter()
                .filter(|k| s.show(k).is_ok())
                .collect::<Vec<_>>())
        })
        .await?;
    let hidden: Vec<crate::names::Key> = keys
        .iter()
        .filter(|k| !visible.iter().any(|v| v == *k))
        .cloned()
        .collect();
    let keys = visible;
    let sweep = keys.clone();
    let (upvoted, mut missing) = server
        .with_store("memory_upvote", move |s| s.record_useful_many(&sweep))
        .await?;
    for key in hidden {
        if !missing.contains(&key) {
            missing.push(key);
        }
    }
    if upvoted.is_empty() {
        return Err(Error::NotFound(keys.join(", ")));
    }
    tracing::info!(
        tool = "memory_upvote",
        upvoted = upvoted.len(),
        missing = missing.len(),
        "marked useful"
    );
    let upvoted: Vec<serde_json::Value> = upvoted
        .into_iter()
        .map(|(key, times_useful)| serde_json::json!({ "key": key, "times_useful": times_useful }))
        .collect();
    let mut result = serde_json::json!({ "status": "useful", "upvoted": upvoted });
    if !missing.is_empty() {
        result["missing"] = serde_json::json!(missing);
    }
    Ok(json_ok(result))
}

mod server;
pub use server::MemoryServer;
pub(crate) use server::{OwnRowMiss, log_search};
