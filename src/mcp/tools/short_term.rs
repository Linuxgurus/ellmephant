use crate::mcp::context::reader_of;
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = short_term_tool_router, vis = "pub(crate)")]
impl MemoryServer {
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
            .unwrap_or(store::short_term_report::DEFAULT_REPORT_DAYS)
            .clamp(1, store::short_term_report::MAX_REPORT_DAYS);
        let sample_limit = p
            .sample_limit
            .unwrap_or(store::short_term_report::DEFAULT_SAMPLE_LIMIT)
            .clamp(1, store::short_term_report::MAX_SAMPLE_LIMIT);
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
}
