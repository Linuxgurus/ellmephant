use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use crate::store::record;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = record_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "record_append",
        description = RECORD_APPEND_DESCRIPTION,
        annotations(
            title = "Append occurrence record",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_append(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordAppendParams>,
    ) -> std::result::Result<String, String> {
        let actor = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let out = self
            .with_store("record_append", move |s| {
                let rec = record::NewRecord {
                    source: &p.source,
                    kind: p.kind.as_deref().unwrap_or("run"),
                    level: p.level.as_deref(),
                    status: p.status.as_deref(),
                    summary: &p.summary,
                    detail: p.detail.as_deref(),
                    payload: p.payload.as_deref(),
                    subject: p.subject.as_deref(),
                    trace_id: p.trace.as_deref(),
                    dedupe_key: p.dedupe.as_deref(),
                    actor: Some(&actor),
                    promoted_to: p.promoted.as_deref(),
                    keep_until: p.keep_until.as_deref(),
                };
                s.record_append(&rec)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "id": out.0,
            "written": out.1,
        })))
    }

    #[tool(
        name = "learn",
        description = LEARN_DESCRIPTION,
        annotations(
            title = "Learn short-term facts about one thing",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn learn(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<LearnParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let id = self
            .with_store("learn", move |s| {
                let tags = p.tags.unwrap_or_default();
                let affects = p.affects.unwrap_or_default();
                s.learn(
                    &p.about,
                    &p.facts,
                    &tags,
                    &affects,
                    &pen,
                    p.expiration.as_deref(),
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "id": id,
            "status": "pending",
        })))
    }

    #[tool(
        name = "forget",
        description = FORGET_DESCRIPTION,
        annotations(
            title = "Forget a memory",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn forget(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ForgetParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let out = self
            .with_store("forget", move |s| s.forget(&p.information, &pen))
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "record_observe",
        description = RECORD_OBSERVE_DESCRIPTION,
        annotations(
            title = "Record a time-sensitive observation",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_observe(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordObserveParams>,
    ) -> std::result::Result<String, String> {
        let actor = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let subject_out = p.subject.clone();
        let out = self
            .with_store("record_observe", move |s| {
                s.record_observe(&record::Observation {
                    source: &p.source,
                    subject: &p.subject,
                    value: &p.value,
                    detail: p.detail.as_deref(),
                    keep_until: p.keep_until.as_deref(),
                    dedupe_key: p.dedupe.as_deref(),
                    actor: Some(&actor),
                })
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "id": out.0,
            "written": out.1,
            "kind": "observation",
            "subject": subject_out,
        })))
    }

    #[tool(
        name = "record_close",
        description = RECORD_CLOSE_DESCRIPTION,
        annotations(
            title = "Close a record trace",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn record_close(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordCloseParams>,
    ) -> std::result::Result<String, String> {
        let actor = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let summary = p.summary.unwrap_or_else(|| "resolved".into());
        let trace = p.trace.clone();
        let id = self
            .with_store("record_close", move |s| {
                s.record_close(&p.trace, &summary, Some(&actor))
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({ "id": id, "trace": trace })))
    }

    #[tool(
        name = "record_list",
        description = RECORD_LIST_DESCRIPTION,
        annotations(
            title = "List record-shelf rows",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_list(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordListParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let rows = self
            .with_read("record_list", reader, move |s| {
                let filter = record::Filter {
                    source: p.source.as_deref(),
                    kind: p.kind.as_deref(),
                    subject: p.subject.as_deref(),
                    trace_id: p.trace.as_deref(),
                    status: p.status.as_deref(),
                    since: p.since.as_deref(),
                    until: p.until.as_deref(),
                    limit: p.limit.unwrap_or(50),
                    include_detail: p.detail.unwrap_or(false),
                    include_expired: p.expired.unwrap_or(false),
                };
                s.record_list(&filter)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&rows).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "record_search",
        description = RECORD_SEARCH_DESCRIPTION,
        annotations(
            title = "Search record shelf",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_search(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordSearchParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let rows = self
            .with_read("record_search", reader, move |s| {
                s.record_search(
                    &p.query,
                    p.limit.unwrap_or(20),
                    p.detail.unwrap_or(false),
                    p.expired.unwrap_or(false),
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&rows).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "record_latest",
        description = RECORD_LATEST_DESCRIPTION,
        annotations(
            title = "Latest record observations",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_latest(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordLatestParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let rows = self
            .with_read("record_latest", reader, move |s| {
                s.record_latest(
                    p.source.as_deref(),
                    p.subject.as_deref(),
                    p.limit.unwrap_or(50),
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&rows).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "record_digest",
        description = RECORD_DIGEST_DESCRIPTION,
        annotations(
            title = "Consume record shelf",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn record_digest(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordDigestParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let report = self
            .with_store("record_digest", move |s| {
                s.record_digest(
                    p.limit.unwrap_or(200),
                    p.hold_secs.unwrap_or(record::DEFAULT_HOLD_SECS),
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&report).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "record_prune",
        description = RECORD_PRUNE_DESCRIPTION,
        annotations(
            title = "Prune record shelf",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_prune(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecordPruneParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let apply = p.apply.unwrap_or(false);
        let (count, by_source) = self
            .with_store("record_prune", move |s| s.record_prune(apply))
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "apply": apply,
            "count": count,
            "by_source": by_source,
        })))
    }
}
