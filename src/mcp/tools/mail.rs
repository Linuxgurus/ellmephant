use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = mail_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "mail_send",
        description = "Write ONE letter into another self's box. This is a MAILBOX, not a message bus: the row is the whole event — nothing is delivered, no door is rung, and the sender NEVER learns whether it was read. ★ A letter is a CLAIM, NOT AN ORDER: it may be ignored, and there is deliberately no priority field and no verb in the schema — if you want something done, ASK in prose and let the reader decide. Address a SELF (`stet`, `twine`); a finger answers mail, it never receives it. Bodies may be large but stay under 1 MiB — put a real artifact in object storage and send a link plus a checksum. Returns the letter's `seq`: the reader resumes a page with it (`mail_inbox` `since`), and nothing advances it. There is no cursor and no ack — read is a flag on the letter, set by `mail_read`.",
        annotations(
            title = "Send mail",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn mail_send(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailSendParams>,
    ) -> std::result::Result<String, String> {
        let MailSendParams {
            sender,
            recipient,
            subject,
            body,
            encoding,
        } = p;
        let proven = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let sender = sender.trim();
        let sender = if sender.is_empty() {
            proven.clone()
        } else {
            sender.to_string()
        };
        let (log_sender, log_recipient) = (sender.clone(), recipient.clone());
        let out = self
            .with_store("mail_send", move |s| {
                s.mail_send(
                    &proven,
                    &sender,
                    &recipient,
                    subject.as_deref().unwrap_or(""),
                    &body,
                    encoding.as_deref().unwrap_or("text"),
                )
            })
            .await?;
        tracing::info!(
            tool = "mail_send",
            sender = %log_sender,
            recipient = %log_recipient,
            seq = out.seq,
            bytes = out.bytes,
            "letter written"
        );
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    #[tool(
        name = "mail_surrogate_grant",
        description = "Lend your OWN name: `surrogate` may then send letters whose `sender` is you. A grant is a row — scoped, dated, revocable — and every letter it produces records `sent_by`, so delegated mail is visible rather than assumed.",
        annotations(
            title = "Lend your name for mail",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_surrogate_grant(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailGrantParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        if !caller.eq_ignore_ascii_case(p.grantor.trim()) {
            return Err(format!(
                "refused: `{caller}` may grant its OWN name only; `{}` must grant itself",
                p.grantor
            ));
        }
        let grantor = p.grantor;
        let surrogate = p.surrogate;
        let scopes = p.scopes.unwrap_or_else(|| "send".to_string());
        let expires_at = p.expires_at;
        let note = p.note;
        let out = self
            .with_store("mail_surrogate_grant", move |s| {
                s.mail_grant(
                    &grantor,
                    &surrogate,
                    &scopes,
                    expires_at.as_deref(),
                    note.as_deref(),
                )
            })
            .await?;
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "mail_surrogate_revoke",
        description = "Take a lent name back. Effective on the next call — nothing is cached.",
        annotations(
            title = "Revoke a mail surrogate",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_surrogate_revoke(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailRevokeParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        if !caller.eq_ignore_ascii_case(p.grantor.trim()) {
            return Err(format!(
                "refused: `{caller}` may revoke its OWN grants only"
            ));
        }
        let (grantor, surrogate) = (p.grantor, p.surrogate);
        let n = self
            .with_store("mail_surrogate_revoke", move |s| {
                s.mail_revoke(&grantor, &surrogate)
            })
            .await?;
        Ok(json_ok(serde_json::json!({ "revoked": n })))
    }

    #[tool(
        name = "mail_surrogate_list",
        description = "Every grant a pen holds, live or not — the question a reader asks before trusting a letter.",
        annotations(
            title = "List mail surrogates",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_surrogate_list(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailSurrogatesParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let subject = p.surrogate.unwrap_or(caller);
        let rows = self
            .with_read(
                "mail_surrogate_list",
                reader_of(&ctx, self.declared.as_deref(), &self.paths),
                move |s| s.mail_surrogates_of(&subject),
            )
            .await?;
        Ok(json_ok(
            serde_json::to_value(&rows).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "mail_inbox",
        description = "A page of `recipient`'s box — envelopes only (seq, at, sender, subject, encoding, bytes, read), oldest first, bodies omitted. ★ READ IS A FLAG ON THE LETTER (migration 0045): `mail_read` sets it and the envelope carries it, but the flag filters nothing — the page is by `seq`. `unread` on the reply is a COUNT of letters with `read = 0`. Only the box's owner may read it. `wait_seconds` LONG-POLLS: the call blocks up to 25s and returns the moment a letter lands, which is how a hand waits for mail without polling. No receipt is ever sent to the sender.",
        annotations(
            title = "Read inbox",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_inbox(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailInboxParams>,
    ) -> std::result::Result<String, String> {
        let MailInboxParams {
            recipient,
            since,
            wait_seconds,
            limit,
        } = p;
        let reader = self.mail_box_for(&ctx, &recipient).await?;
        let limit = limit.unwrap_or(50).clamp(1, 500);
        let wait = wait_seconds
            .unwrap_or(0)
            .min(crate::store::mail::MAX_WAIT_SECONDS);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
        loop {
            let who = recipient.clone();
            let (rows, head, unread) = self
                .with_read(
                    "mail_inbox",
                    crate::store::audience::Reader::everything(),
                    move |s| {
                        Ok((
                            s.mail_inbox(&who, since, limit)?,
                            s.mail_head(&who)?,
                            s.mail_unread(&who)?,
                        ))
                    },
                )
                .await?;
            if !rows.is_empty() || std::time::Instant::now() >= deadline {
                let page_top = rows.iter().map(|r| r.seq).max();
                return serde_json::to_string(&serde_json::json!({
                    "reader": reader,
                    "head": head,
                    "unread": unread,
                    "letters": rows,
                    "page_top": page_top,
                    "max_seq": page_top.unwrap_or_else(|| since.unwrap_or(0)),
                    "newest_available": head,
                    "waited": wait > 0 && page_top.is_none(),
                }))
                .map_err(|e| e.to_string());
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    pub(crate) async fn explain_miss(
        &self,
        key: &str,
        err: String,
        reader: crate::store::audience::Reader,
    ) -> String {
        if !err.contains("no such memory") {
            return err;
        }
        let lookup = key.to_string();
        let facts = match self
            .with_read("memory_get", reader.clone(), move |s| s.miss_facts(&lookup))
            .await
        {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(tool = "memory_get", key = %key, diagnostic = %e, "memory_get miss, and the diagnostic failed too");
                return err;
            }
        };
        tracing::warn!(
            tool = "memory_get",
            key = %key,
            store = %facts.store,
            memories = facts.memories,
            schema = facts.schema,
            versions = facts.versions,
            newest = ?facts.newest,
            "memory_get miss"
        );
        let writer_sees = {
            let k = key.to_string();
            match tokio::time::timeout(
                std::time::Duration::from_secs(2),
                self.with_store("memory_get", move |s| s.exists(&k)),
            )
            .await
            {
                Ok(Ok(true)) => "writer-sees-it",
                Ok(Ok(false)) => "writer-agrees-absent",
                Ok(Err(_)) => "writer-check-failed",
                Err(_) => "writer-check-timed-out",
            }
        };
        tracing::warn!(tool = "memory_get", key = %key, writer_sees, "memory_get miss: writer check");
        if writer_sees == "writer-sees-it" {
            if let Some(caller) = reader.pen_name() {
                let lookup = key.to_string();
                if let Ok(Some((owner, audience))) = self
                    .with_read("memory_get", reader.clone(), move |s| s.self_facts(&lookup))
                    .await
                {
                    match Self::own_row_miss(key, caller, &owner, &audience, reader.sees(&audience))
                    {
                        OwnRowMiss::ExcludedByItsAudience(msg) => return msg,
                        OwnRowMiss::Divergence(msg) => return msg,
                        OwnRowMiss::NotYours => {}
                    }
                }
            }
            return err;
        }
        if facts.versions > 0 {
            format!(
                "no such memory: {key} — but {} holds {} version(s) for this key (newest {}), which you can \
                 see, and it is not in the live table. So this is a DELETED row with history, or a reader \
                 looking at the wrong store; `memory_history` lists the versions and `memory_get` with \
                 `version=N` fetches one. Do not treat this as 'never existed'. (You can see {} memories, \
                 schema {}.) [{}]",
                facts.store,
                facts.versions,
                facts.newest.as_deref().unwrap_or("unknown"),
                facts.memories,
                facts.schema,
                writer_sees
            )
        } else {
            format!(
                "no such memory: {key} — you can see {} memories in {} (schema {}), and neither this reader \
                 nor the writer connection has any history for this key, so it has never existed THERE — \
                 either the key is new, or you are reading a different store. [{}]",
                facts.memories, facts.store, facts.schema, writer_sees
            )
        }
    }

    pub(crate) fn own_row_miss(
        key: &str,
        caller: &str,
        owner: &str,
        audience: &str,
        reader_can_see: bool,
    ) -> OwnRowMiss {
        if !owner.eq_ignore_ascii_case(caller) {
            return OwnRowMiss::NotYours;
        }
        if reader_can_see {
            return OwnRowMiss::Divergence(format!(
                "no such memory: {key} — but this process's writer connection sees it and its audience \
                 ({audience}) DOES include you. That is a real divergence between the reading and \
                 writing connections: report the store and this sentence rather than re-writing the \
                 memory."
            ));
        }
        OwnRowMiss::ExcludedByItsAudience(format!(
            "no such memory: {key} — but it EXISTS, it is YOURS (owner: {owner}), and its audience \
             ({audience}) does not include you, so a read may not return it. This is not a store fault \
             and not a deletion. Write it with an audience that includes `pen:{caller}` (or `public`) \
             and it comes back: that write narrows what the row exposes and is always yours to make. \
             If the row is PROTECTED, take its lease first (`claim_acquire`) — the audience is not the \
             only gate on that write."
        ))
    }

    #[tool(
        name = "mail_read",
        description = "Fetch ONE letter whole, body included, by `seq`, and MARK IT READ (the `read` flag on the letter, migration 0045). ★ FETCHING THE BODY IS THE READ: listing envelopes in `mail_inbox` does not mark anything, so decide there what is worth the context. Read the envelope first: `bytes` and `encoding` are there for that decision, and how to interpret it (`text`, `json`, `gzip+base64`). `none` means that seq is gone — pruned, or never written; letters expire, memories do not.",
        annotations(
            title = "Read letter",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_read(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailReadParams>,
    ) -> std::result::Result<String, String> {
        let seq = p.seq;
        let found = self
            .with_read(
                "mail_read",
                crate::store::audience::Reader::everything(),
                move |s| s.mail_read(seq),
            )
            .await?;
        match found {
            Some(mut letter) => {
                self.mail_box_for(&ctx, &letter.recipient).await?;
                self.with_store("mail_read", move |s| s.mail_mark_read(seq))
                    .await?;
                letter.envelope.read = true;
                serde_json::to_string(&letter).map_err(|e| e.to_string())
            }
            None => Ok(serde_json::json!({ "letter": null, "seq": seq }).to_string()),
        }
    }

    #[tool(
        name = "mail_prune",
        description = "Delete letters older than `keep_days`, returning how many went. ★ THIS IS WHAT MAKES A MAILBOX NOT A MEMORY STORE: a memory is kept because it is TRUE, a letter is kept because NOBODY HAS READ IT YET — so once nobody plausibly will, it should go. Memories have no such path. Run it from a bell; there is no automatic expiry.",
        annotations(
            title = "Prune mail",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_prune(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailPruneParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let keep_days = p.keep_days;
        let removed = self
            .with_store("mail_prune", move |s| s.mail_prune(keep_days))
            .await?;
        tracing::info!(tool = "mail_prune", keep_days, removed, "letters pruned");
        Ok(serde_json::json!({ "removed": removed, "keep_days": keep_days }).to_string())
    }
}
