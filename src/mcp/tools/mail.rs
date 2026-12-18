use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = mail_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "mail_send",
        description = "Write ONE letter into another self's box. This is a MAILBOX, not a message bus: the row is the whole event — nothing is delivered, no door is rung, and the sender NEVER learns whether it was read. ★ A letter is a CLAIM, NOT AN ORDER: it may be ignored, and there is deliberately no priority field and no verb in the schema — if you want something done, ASK in prose and let the reader decide. Address a SELF (`stet`, `twine`); a finger answers mail, it never receives it. Bodies may be large but stay under 1 MiB — put a real artifact in object storage and send a link plus a checksum. Returns the letter's `seq`: the reader pages with it (`mail_index` `before`, `mail_next` `after`), and nothing advances it. There is no cursor and no ack — read is a flag on the letter, set by `mail_next` / `mail_get`.",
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
            crate::names::Pen::new(sender).map_err(|e| e.to_string())?
        };
        let recipient = crate::names::Pen::new(&recipient).map_err(|e| e.to_string())?;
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
        let cmd = crate::ops::MailGrant {
            grantor: p.grantor,
            surrogate: p.surrogate,
            scopes: p.scopes.unwrap_or_else(|| "send".to_string()),
            expires_at: p.expires_at,
            note: p.note,
        };
        let out = self
            .with_store("mail_surrogate_grant", move |s| {
                crate::ops::mail_surrogate_grant(s, &caller, cmd)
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
        let (grantor, surrogate) = (p.grantor, p.surrogate);
        let n = self
            .with_store("mail_surrogate_revoke", move |s| {
                crate::ops::mail_surrogate_revoke(s, &caller, &grantor, &surrogate)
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
        let subject = match p.surrogate {
            Some(name) => crate::names::Pen::new(&name).map_err(|e| e.to_string())?,
            None => caller,
        };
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
        name = "mail_index",
        description = "A page of YOUR box, newest first — envelopes only (seq, at, sender, subject, encoding, bytes, read), bodies omitted; page backwards with `before` (letters `seq < before`). ★ THE INDEX IS A VIEW: it never moves the read flag. `head` is the newest seq in the box and `unread` is a COUNT of the whole box's letters with `read = 0`, not of this page. `subject` is cut to 70 characters here (the whole one is in `mail_get`). Only the proven pen's own box is readable. The four verbs: `mail_index` and `mail_search` are views; `mail_next` and `mail_get` deliver a body and mark it read. No receipt is ever sent to the sender.",
        annotations(
            title = "Index mail",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_index(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailIndexParams>,
    ) -> std::result::Result<String, String> {
        let who = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let before = p.before;
        let count = p.count.unwrap_or(10).clamp(1, 500);
        let (rows, head, unread) = self
            .with_read(
                "mail_index",
                reader_of(&ctx, self.declared.as_deref(), &self.paths),
                move |s| {
                    Ok((
                        s.mail_index(&who, before, count)?,
                        s.mail_head(&who)?,
                        s.mail_unread(&who)?,
                    ))
                },
            )
            .await?;
        serde_json::to_string(&serde_json::json!({
            "head": head,
            "unread": unread,
            "letters": rows,
        }))
        .map_err(|e| e.to_string())
    }

    #[tool(
        name = "mail_next",
        description = "The QUEUE: the OLDEST unread letter in your box, body included, handed to you and marked read in the same breath. ★ `after` IS A JOIN HANDSHAKE, USED ONCE: `mail_index(count: 1)` gives `head`, then `mail_next(after: head)` watches from there; after that the read flag is the bookkeeping and `after` is omitted. `wait_seconds` LONG-POLLS (max 25) and returns the moment an unread letter lands — the only blocking mail verb. `letter` is null when the queue is empty. Definitionally this is `mail_get(oldest unread)`, so no code has to remember which verb delivered a letter.",
        annotations(
            title = "Take the next letter",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn mail_next(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailNextParams>,
    ) -> std::result::Result<String, String> {
        let who = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let wait = p
            .wait_seconds
            .unwrap_or(0)
            .min(crate::store::mail::MAX_WAIT_SECONDS);
        let (letter, unread) = self
            .mail_next_wait(&who, p.after, wait)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&serde_json::json!({
            "unread": unread,
            "letter": letter,
        }))
        .map_err(|e| e.to_string())
    }

    #[tool(
        name = "mail_get",
        description = "Fetch ONE letter whole, body included, by `seq`, and MARK IT READ (idempotent). ★ FETCHING THE BODY IS THE READ: `mail_index` and `mail_search` never mark anything, so decide there what is worth the context. The whole subject is returned here, unlike the index's truncated one. `letter` is null when that seq is not in your box — pruned, or never written; letters expire, memories do not. `unread` is the box's remaining count.",
        annotations(
            title = "Get a letter",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_get(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailGetParams>,
    ) -> std::result::Result<String, String> {
        let who = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let seq = p.seq;
        let (letter, unread) = self
            .with_store("mail_get", move |s| s.mail_get(&who, seq))
            .await?;
        serde_json::to_string(&serde_json::json!({
            "unread": unread,
            "letter": letter,
        }))
        .map_err(|e| e.to_string())
    }

    #[tool(
        name = "mail_search",
        description = "Find letters by words in the SUBJECT, BODY or SENDER — your box only, newest match first, same envelope shape and `before`/`count` knobs as `mail_index`. ★ SEARCH IS A VIEW AND NEVER MARKS READ: it is the one place the flag must not move, because finding a letter is not fetching it. Every term must appear; a one-letter term is refused. Returns `head`, `unread` and the matching envelopes (subject cut to 70 characters; `mail_get` has the whole one).",
        annotations(
            title = "Search mail",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn mail_search(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MailSearchParams>,
    ) -> std::result::Result<String, String> {
        let who = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let (needle, before, count) = (p.needle, p.before, p.count.unwrap_or(10).clamp(1, 500));
        let (rows, head, unread) = self
            .with_read(
                "mail_search",
                reader_of(&ctx, self.declared.as_deref(), &self.paths),
                move |s| {
                    Ok((
                        s.mail_search(&who, &needle, before, count)?,
                        s.mail_head(&who)?,
                        s.mail_unread(&who)?,
                    ))
                },
            )
            .await?;
        serde_json::to_string(&serde_json::json!({
            "head": head,
            "unread": unread,
            "letters": rows,
        }))
        .map_err(|e| e.to_string())
    }

    /// The long poll both doors share: try the queue, then wait for an unread
    /// letter to land. Each attempt is one transaction, so a letter cannot be
    /// handed to two callers.
    pub(crate) async fn mail_next_wait(
        &self,
        who: &crate::names::Pen,
        after: Option<i64>,
        wait: u64,
    ) -> crate::error::Result<(Option<crate::store::mail::Letter>, i64)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
        loop {
            let box_name = who.clone();
            let (letter, unread) = self
                .with_store("mail_next", move |s| s.mail_next(&box_name, after))
                .await?;
            if letter.is_some() || std::time::Instant::now() >= deadline {
                return Ok((letter, unread));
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
        let lookup = match crate::names::Key::new(key) {
            Ok(k) => k,
            Err(_) => return err,
        };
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
            let k = match crate::names::Key::new(key) {
                Ok(k) => k,
                Err(_) => return err,
            };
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
                let lookup = match crate::names::Key::new(key) {
                    Ok(k) => k,
                    Err(_) => return err,
                };
                if let Ok(Some((owner, audience))) = self
                    .with_read("memory_get", reader.clone(), move |s| s.self_facts(&lookup))
                    .await
                {
                    match Self::own_row_miss(
                        key,
                        caller,
                        owner.as_str(),
                        audience.as_str(),
                        reader.sees(&audience),
                    ) {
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
        name = "mail_prune",
        description = "Delete letters older than `keep_days`, returning how many went. ★ THIS IS WHAT MAKES A MAILBOX NOT A MEMORY STORE: a letter is kept because NOBODY HAS READ IT YET — so once nobody plausibly will, it should go. A memory is kept because it is TRUE and never ends from being unread; but a writer may declare that a truth has a shelf life (`keep_until`), and then the memory is purged — no version, no tombstone. Run mail pruning from a bell; there is no automatic expiry for letters.",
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
