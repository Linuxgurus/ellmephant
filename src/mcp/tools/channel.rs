use crate::mcp::context::{caller_of, pen_name, reader_of};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = channel_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "channel_list",
        description = "List the channels this store knows. For a PROVEN pen it also returns `unread` per channel: messages from other pens after that pen's read position. ★ Listing moves nothing; `channel_history` advances the read position.",
        annotations(
            title = "List channels",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn channel_list(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .proven()
            .cloned();
        let caller = pen.clone();
        let out = self
            .with_read(
                "channel_list",
                reader_of(&ctx, self.declared.as_deref(), &self.paths),
                move |s| {
                    let channels = s.channels()?;
                    let unread = match caller.as_ref() {
                        Some(p) => s.channel_unread(p)?,
                        None => Vec::new(),
                    };
                    Ok((channels, unread))
                },
            )
            .await?;
        let (channels, unread) = out;
        serde_json::to_string(&serde_json::json!({
            "channels": channels,
            "unread": unread,
            "listener": pen,
        }))
        .map_err(|e| e.to_string())
    }

    #[tool(
        name = "channel_send",
        description = "Say ONE message in one channel. This is a channel, not a memory: the message is a log line, and it becomes a memory only when a pen writes one deliberately. A write needs a PROVEN pen. Returns the message with its `seq`.",
        annotations(
            title = "Send to a channel",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn channel_send(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ChannelSendParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let ChannelSendParams {
            channel,
            body,
            reply_to,
        } = p;
        let chan = crate::names::ChannelKey::new(&channel).map_err(|e| e.to_string())?;
        let who = pen.clone();
        let msg = self
            .with_store("channel_send", move |s| {
                s.channel_send(&who, &chan, &body, reply_to)
            })
            .await?;
        tracing::info!(tool = "channel_send", pen = %pen, channel = %channel, seq = msg.seq, "channel message sent");
        serde_json::to_string(&msg).map_err(|e| e.to_string())
    }

    #[tool(
        name = "channel_history",
        description = "Read a channel's LOG: what was said, with optional `since` and `limit`. Reading advances this pen's read position for the channel to the newest message returned, clearing unread up to there; an older `since` never moves it backwards.",
        annotations(
            title = "Read channel history",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn channel_history(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ChannelHistoryParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let ChannelHistoryParams {
            channel,
            since,
            limit,
        } = p;
        let chan = crate::names::ChannelKey::new(&channel).map_err(|e| e.to_string())?;
        let (since, limit) = (since.unwrap_or(0), limit.unwrap_or(50));
        let who = pen.clone();
        let rows = self
            .with_store("channel_history", move |s| {
                s.channel_history(&who, &chan, since, limit)
            })
            .await?;
        serde_json::to_string(&serde_json::json!({ "channel": channel, "messages": rows }))
            .map_err(|e| e.to_string())
    }

    #[tool(
        name = "channel_wait",
        description = "WAIT for channel messages to arrive, up to `timeout_secs` (max 25), returning messages from other pens after `after`. A wait does not move the read position; call `channel_history` to read.",
        annotations(
            title = "Wait for channel messages",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn channel_wait(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ChannelWaitParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let after = match p.after {
            Some(after) => after,
            None => {
                let who = pen.clone();
                self.with_read(
                    "channel_wait",
                    reader_of(&ctx, self.declared.as_deref(), &self.paths),
                    move |s| s.channel_head(&who),
                )
                .await?
            }
        };
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_secs(p.timeout_secs.unwrap_or(0).min(25));
        loop {
            let who = pen.clone();
            let rows = self
                .with_read(
                    "channel_wait",
                    reader_of(&ctx, self.declared.as_deref(), &self.paths),
                    move |s| s.channel_since(&who, after, 200),
                )
                .await?;
            if !rows.is_empty() || std::time::Instant::now() >= deadline {
                let truncated = rows.len() >= 200;
                return serde_json::to_string(&serde_json::json!({
                    "after": after,
                    "messages": rows,
                    "truncated": truncated,
                }))
                .map_err(|e| e.to_string());
            }
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
    }

    #[tool(
        name = "channel_create",
        description = "Create ONE channel (a room). Any proven pen may create one; a key is created once and there is no rename.",
        annotations(
            title = "Create a channel",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn channel_create(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ChannelCreateParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let key = crate::names::ChannelKey::new(&p.channel).map_err(|e| e.to_string())?;
        let (who, title) = (pen.clone(), p.title.clone());
        let made = self
            .with_store("channel_create", move |s| {
                s.channel_create(&who, &key, &title)
            })
            .await?;
        tracing::info!(tool = "channel_create", pen = %pen, channel = %made.key, "channel created");
        serde_json::to_string(&made).map_err(|e| e.to_string())
    }
}
