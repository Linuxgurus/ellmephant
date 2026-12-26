use crate::mcp::context::pen_name;
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = config_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "config_get",
        description = "Read one CONFIG item: a small stored answer to `how should this run` (e.g. \
                       `recess_daily_time`). Returns the item, or `null` when no such item exists.",
        annotations(
            title = "Read config",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn config_get(
        &self,
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ConfigGetParams>,
    ) -> std::result::Result<String, String> {
        let key = p.key;
        let item = self
            .with_read("config_get", move |s| s.config_get(&key))
            .await?;
        tracing::info!(tool = "config_get", found = item.is_some(), "config read");
        Ok(json_ok(
            serde_json::to_value(&item).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "config_set",
        description = "Change an EXISTING config item's value. This cannot create an item: \
                       `config_define` creates it first. Returns the item as stored, with the new \
                       `updated_at`.",
        annotations(
            title = "Set config",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn config_set(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ConfigSetParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let ConfigSetParams { key, value, source } = p;
        let log_key = key.clone();
        let item = self
            .with_store("config_set", move |s| {
                s.config_set(&key, &value, source.as_deref())
            })
            .await?;
        tracing::info!(tool = "config_set", key = %log_key, "config written");
        Ok(json_ok(
            serde_json::to_value(&item).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "config_define",
        description = "Create a config item, or replace one. `source` is REQUIRED: the reason \
                       belongs on the row. Returns the item as stored.",
        annotations(
            title = "Define config",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn config_define(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ConfigDefineParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let ConfigDefineParams { key, value, source } = p;
        let log_key = key.clone();
        let item = self
            .with_store("config_define", move |s| {
                s.config_define(&key, &value, &source)
            })
            .await?;
        tracing::info!(tool = "config_define", key = %log_key, "config defined");
        Ok(json_ok(
            serde_json::to_value(&item).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "config_unset",
        description = "REMOVE a config item. An item that is already absent is not an error; it \
                       is the state you asked for, and the status says `absent`. NO VERSIONS: the \
                       value and its `source` are gone. An unset RELEASES THE KEY NAME, so the next \
                       config_define creates a fresh row. Prefer `config_set` when only the value \
                       is wrong.",
        annotations(
            title = "Unset config",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn config_unset(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ConfigUnsetParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let ConfigUnsetParams { key } = p;
        let log_key = key.clone();
        let removed = self
            .with_store("config_unset", move |s| s.config_unset(&key))
            .await?;
        tracing::info!(
            tool = "config_unset",
            key = %log_key,
            removed = removed.is_some(),
            "config unset"
        );
        Ok(json_ok(serde_json::json!({
            "status": if removed.is_some() { "removed" } else { "absent" },
            "key": log_key,
        })))
    }

    #[tool(
        name = "config_list",
        description = "List the config items in key order, optionally filtered by a name `prefix` \
                       (`recess` finds a namespace). Use it before inventing a name: `config_get` \
                       on a name nobody defined returns `null`.",
        annotations(
            title = "List config",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn config_list(
        &self,
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ConfigListParams>,
    ) -> std::result::Result<String, String> {
        let prefix = p.prefix;
        let items = self
            .with_read("config_list", move |s| s.config_list(prefix.as_deref()))
            .await?;
        tracing::info!(tool = "config_list", items = items.len(), "config listed");
        Ok(json_ok(serde_json::json!({ "config": items })))
    }
}
