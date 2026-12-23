use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use crate::store::links::Rel;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

const RECHECK_DESCRIPTION: &str = "Confirm a memory was rechecked. This is a write, not a read: it snapshots the current state \
     into a version whose note names today's date (`rechecked <date>, still true`, or \
     `rechecked <date>: <note>`), updates `recheck_by` to the next deadline (omitted/empty clears \
     it), and records the proven pen as the last writer. Body and title are unchanged. Needs the \
     row's write authority and the protected lease; a read that leaves no trace is a no-op.";

const EDGE_DESCRIPTION: &str = "Assert or remove one typed edge between memories (or a memory and a `prj:<key>` project). \
     Vocabulary: `see`, `supersedes`, `part-of`, `contradicts`. The edge records the proven pen \
     as `asserted_by` and the time it was asserted; the store does not arbitrate opposite claims \
     and does not hide superseded rows. `remove: true` deletes the edge. Both paths need the \
     source row's write authority and protected lease. Repair respects the boundary: a protected \
     row still needs its lease, and the acting pen is the one recorded.";

const EDGES_DESCRIPTION: &str = "List typed edges visible to this reader, optionally filtered to edges touching one `key` \
     (either direction) and one `rel`. Rows carry `from`, `to`, `to_type`, `rel`, `asserted_by` \
     and `asserted_at`.";

const RECHECK_DUE_DESCRIPTION: &str = "List live memories and projects whose `recheck_by` deadline is in the past. A future date is \
     absent. Retention is never implied: a due row still reads normally and is marked \
     `recheck_due` on `memory_get`.";

const CONTRADICTIONS_DESCRIPTION: &str = "The contradiction queue: one item per unordered key pair carrying `supersedes` or \
     `contradicts` edges, with every direction and every assertor (`asserted_by`, `asserted_at`) \
     — the store picks neither. Named signals record which edge kinds are present; due-for-recheck \
     rows are listed separately under `due` with signal `recheck_due`. No blended score, no \
     vote, no automatic resolution. Visible-scoped through the caller's reader.";

const DIFF_DESCRIPTION: &str = "State-vs-record view: the LIVE memory text beside its last N versions, each with \
     `last_written_by`, `note`, `written_at` and a line diff against current text. Only the \
     retained policy window is available (`history_keep`, default 3 per key). A diff, not a \
     judgment: nothing here edits, hides or resolves either side.";

#[tool_router(router = consistency_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "memory_recheck",
        description = RECHECK_DESCRIPTION,
        annotations(
            title = "Confirm memory recheck",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn memory_recheck(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RecheckParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let key = crate::names::Key::new(&p.key).map_err(|e| e.to_string())?;
        let log_key = key.to_string();
        let out = self
            .with_store("memory_recheck", move |s| {
                s.recheck(&key, &pen, p.note.as_deref(), p.recheck_by.as_deref())
            })
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!(tool = "memory_recheck", key = %log_key, version = out.version, "recheck recorded");
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_edge",
        description = EDGE_DESCRIPTION,
        annotations(
            title = "Assert typed edge",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_edge(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<EdgeParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let rel = Rel::parse(&p.rel).ok_or_else(|| {
            format!(
                "unknown rel `{}`: use see | supersedes | part-of | contradicts",
                p.rel
            )
        })?;
        let from = crate::names::Key::new(&p.from).map_err(|e| e.to_string())?;
        let remove = p.remove.unwrap_or(false);
        let to = p.to.clone();
        let log_from = from.to_string();
        if remove {
            let removed = self
                .with_store("memory_edge", move |s| s.remove_edge(&from, &to, rel, &pen))
                .await
                .map_err(|e| e.to_string())?;
            tracing::info!(tool = "memory_edge", from = %log_from, rel = rel.as_str(), removed, "edge removed");
            return Ok(json_ok(serde_json::json!({
                "status": if removed { "removed" } else { "absent" },
                "from": log_from,
                "to": p.to,
                "rel": rel.as_str(),
                "removed": removed,
            })));
        }
        let out = self
            .with_store("memory_edge", move |s| s.assert_edge(&from, &to, rel, &pen))
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!(
            tool = "memory_edge",
            from = %out.from,
            to = %out.to,
            rel = out.rel.as_str(),
            asserted_by = %out.asserted_by,
            "edge asserted"
        );
        Ok(json_ok(serde_json::json!({
            "status": "asserted",
            "edge": out,
        })))
    }

    #[tool(
        name = "memory_edges",
        description = EDGES_DESCRIPTION,
        annotations(
            title = "List typed edges",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_edges(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<EdgesParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let rel = match p.rel.as_deref() {
            Some(raw) => Some(Rel::parse(raw).ok_or_else(|| {
                format!("unknown rel `{raw}`: use see | supersedes | part-of | contradicts")
            })?),
            None => None,
        };
        let key = p.key;
        let rows = self
            .with_read("memory_edges", reader, move |s| {
                s.edges(key.as_deref(), rel)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({ "edges": rows })))
    }

    #[tool(
        name = "memory_recheck_due",
        description = RECHECK_DUE_DESCRIPTION,
        annotations(
            title = "Due rechecks",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_recheck_due(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<RecheckDueParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let rows = self
            .with_read("memory_recheck_due", reader, |s| s.due())
            .await
            .map_err(|e| e.to_string())?;
        Ok(json_ok(serde_json::json!({ "due": rows })))
    }

    #[tool(
        name = "memory_contradictions",
        description = CONTRADICTIONS_DESCRIPTION,
        annotations(
            title = "Contradiction queue",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_contradictions(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ContradictionsParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let queue = self
            .with_read("memory_contradictions", reader, |s| s.queue())
            .await
            .map_err(|e| e.to_string())?;
        tracing::debug!(
            tool = "memory_contradictions",
            pairs = queue.pairs.len(),
            due = queue.due.len(),
            "contradiction queue"
        );
        Ok(json_ok(
            serde_json::to_value(&queue).map_err(|e| e.to_string())?,
        ))
    }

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
