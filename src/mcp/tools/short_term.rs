use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = short_term_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "short_term_claim",
        description = SHORT_TERM_CLAIM_DESCRIPTION,
        annotations(
            title = "Claim one short-term item",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn short_term_claim(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ShortTermClaimsParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let item = self
            .with_store("short_term_claim", move |s| s.short_term_claim(&pen))
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({ "item": item })))
    }

    #[tool(
        name = "short_term_group_pull",
        description = SHORT_TERM_GROUP_PULL_DESCRIPTION,
        annotations(
            title = "Pull one short-term consolidation group",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn short_term_group_pull(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermGroupPullParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let limit = p
            .limit
            .unwrap_or(store::consolidator::DEFAULT_GROUP_LIMIT)
            .clamp(1, store::consolidator::MAX_GROUP_LIMIT);
        let out = self
            .with_store("short_term_group_pull", move |s| {
                s.short_term_group_pull(&pen, limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_group_peek",
        description = SHORT_TERM_GROUP_PEEK_DESCRIPTION,
        annotations(
            title = "Peek one due short-term consolidation group",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn short_term_group_peek(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermGroupPullParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let limit = p
            .limit
            .unwrap_or(store::consolidator::DEFAULT_GROUP_LIMIT)
            .clamp(1, store::consolidator::MAX_GROUP_LIMIT);
        let out = self
            .with_read("short_term_group_peek", reader, move |s| {
                s.short_term_group_peek(limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_group",
        description = SHORT_TERM_GROUP_DESCRIPTION,
        annotations(
            title = "Read one short-term group",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn short_term_group(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermGroupParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let group_id = p.group_id;
        let label = group_id.clone();
        let items = self
            .with_read("short_term_group", reader, move |s| {
                s.short_term_group(&group_id)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "group_id": label,
            "count": items.len(),
            "items": items,
        })))
    }

    #[tool(
        name = "short_term_neighbours",
        description = SHORT_TERM_NEIGHBOURS_DESCRIPTION,
        annotations(
            title = "Long-term neighbours for a short-term item",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn short_term_neighbours(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermNeighboursParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let limit = p
            .limit
            .unwrap_or(store::consolidator::DEFAULT_NEIGHBOURS)
            .clamp(1, store::consolidator::MAX_NEIGHBOURS);
        let neighbours = self
            .with_read("short_term_neighbours", reader, move |s| {
                s.short_term_neighbours(p.id, limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&neighbours).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_receipt",
        description = SHORT_TERM_RECEIPT_DESCRIPTION,
        annotations(
            title = "Record a short-term receipt",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn short_term_receipt(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermReceiptParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let outcome = p.outcome;
        let filed_key = p.filed_key;
        let reason = p.reason;
        let receipt = p.receipt;
        let id = p.id;
        let out = self
            .with_store("short_term_receipt", move |s| {
                s.short_term_receipt(
                    &pen,
                    &store::consolidator::ReceiptInput {
                        id,
                        outcome: &outcome,
                        filed_key: filed_key.as_deref(),
                        reason: reason.as_deref(),
                        receipt: receipt.as_deref(),
                    },
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_forget",
        description = SHORT_TERM_FORGET_DESCRIPTION,
        annotations(
            title = "Execute one short-term forget item",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn short_term_forget(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermForgetParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let out = self
            .with_store("short_term_forget", move |s| {
                s.short_term_forget(&pen, p.id, p.receipt.as_deref())
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_report",
        description = SHORT_TERM_REPORT_DESCRIPTION,
        annotations(
            title = "Weekly short-term discard read",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn short_term_report(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermReportParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let days = p
            .days
            .unwrap_or(store::short_term::DEFAULT_REPORT_DAYS)
            .clamp(1, store::short_term::MAX_REPORT_DAYS);
        let sample_limit = p
            .sample_limit
            .unwrap_or(store::short_term::DEFAULT_SAMPLE_LIMIT)
            .clamp(1, store::short_term::MAX_SAMPLE_LIMIT);
        let out = self
            .with_read("short_term_report", reader, move |s| {
                s.short_term_report(days, sample_limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "short_term_list",
        description = SHORT_TERM_LIST_DESCRIPTION,
        annotations(
            title = "List short-term queue",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn short_term_list(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ShortTermListParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let limit = p
            .limit
            .unwrap_or(store::consolidator::DEFAULT_LIST_LIMIT)
            .clamp(1, store::consolidator::MAX_LIST_LIMIT);
        let items = self
            .with_read("short_term_list", reader, move |s| {
                s.short_term_list(p.status.as_deref(), limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({
            "count": items.len(),
            "items": items,
        })))
    }
}
