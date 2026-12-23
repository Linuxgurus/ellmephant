use crate::mcp::context::reader_of;
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

const DIFF_DESCRIPTION: &str = "State-vs-record view: the LIVE memory text beside its last N versions, each with \
     `last_written_by`, `note`, `written_at` and a line diff against current text. Only the \
     retained policy window is available (`history_keep`, default 3 per key). A diff, not a \
     judgment: nothing here edits, hides or resolves either side.";

#[tool_router(router = consistency_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "memory_diff",
        description = DIFF_DESCRIPTION,
        annotations(
            title = "State vs record",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_diff(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<DiffParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let key = crate::names::Key::new(&p.key).map_err(|e| e.to_string())?;
        let limit = p.n.unwrap_or(5).clamp(1, 50);
        let view = self
            .with_read("memory_diff", reader, move |s| {
                s.state_vs_record(&key, limit)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(
            serde_json::to_value(&view).map_err(|e| e.to_string())?,
        ))
    }
}
