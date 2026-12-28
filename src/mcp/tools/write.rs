use crate::mcp::context::{caller_of, pen_name};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = write_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "memory_upsert",
        description = UPSERT_DESCRIPTION,
        annotations(
            title = "Upsert memory",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_upsert(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<UpsertParams>,
    ) -> std::result::Result<String, String> {
        let claimed = p.as_pen.clone();
        let parts = p.into_parts();
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let credit = match claimed {
            Some(name) => Some(crate::names::Pen::new(&name).map_err(|e| e.to_string())?),
            None => None,
        };
        let outcome = self
            .with_store("memory_upsert", move |s| {
                crate::ops::memory_upsert(
                    s,
                    &caller,
                    crate::ops::Upsert {
                        patch: parts.patch,
                        credit,
                    },
                )
            })
            .await?;
        tracing::info!(
            tool = "memory_upsert",
            key = %outcome.key,
            created = outcome.created,
            queued = outcome.queued,
            conflict = ?outcome.conflict,
            "memory stored"
        );
        upsert_reply(outcome)
    }

    #[tool(
        name = "subject_filing",
        description = SUBJECT_FILING_DESCRIPTION,
        annotations(
            title = "File memory to a subject",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn subject_filing(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SubjectFilingParams>,
    ) -> std::result::Result<String, String> {
        let parts = p.into_parts();
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let credit = match parts.credit {
            Some(name) => Some(crate::names::Pen::new(&name).map_err(|e| e.to_string())?),
            None => None,
        };
        let outcome = self
            .with_store("subject_filing", move |s| {
                crate::ops::subject_filing(
                    s,
                    &caller,
                    crate::ops::Filing {
                        patch: parts.patch,
                        credit,
                        request: parts.request,
                    },
                )
            })
            .await?;
        tracing::info!(
            tool = "subject_filing",
            key = %outcome.key,
            created = outcome.created,
            queued = outcome.queued,
            conflict = ?outcome.conflict,
            "memory filed"
        );
        upsert_reply(outcome)
    }

    #[tool(
        name = "subject_merge",
        description = SUBJECT_MERGE_DESCRIPTION,
        annotations(
            title = "Merge subjects",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn subject_merge(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SubjectMergeParams>,
    ) -> std::result::Result<String, String> {
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let from = p.from.into_vec();
        let into = p.into;
        let log_into = into.clone();
        let out = self
            .with_store("subject_merge", move |s| {
                crate::ops::subject_merge(s, &caller, &from, &into)
            })
            .await?;
        tracing::info!(
            tool = "subject_merge",
            into = %log_into,
            subjects = out.subjects_removed,
            memories = out.memories_moved,
            "subjects merged"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "subject_split",
        description = SUBJECT_SPLIT_DESCRIPTION,
        annotations(
            title = "Split subject",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn subject_split(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SubjectSplitParams>,
    ) -> std::result::Result<String, String> {
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let keys = p
            .keys
            .into_vec()
            .into_iter()
            .map(|k| crate::names::Key::new(&k).map_err(|e| e.to_string()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let key = p.key;
        let new_key = p.new_key;
        let log_key = key.clone();
        let log_new = new_key.clone();
        let out = self
            .with_store("subject_split", move |s| {
                crate::ops::subject_split(s, &caller, &key, &new_key, &keys)
            })
            .await?;
        tracing::info!(
            tool = "subject_split",
            key = %log_key,
            new_key = %log_new,
            memories = out.memories_moved,
            "subject split"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_delete",
        description = "Kill one memory by `key` — gone from search and from `memory_get`, no undo. Nothing is LOST: the delete snapshots the state it removes first, so its VERSIONS remain and the NEWEST of them is the content it held (`memory_history KEY`). `memory_history_erase` is the act that truly destroys. Expiry (`keep_until`) is the OPPOSITE promise: a row past its deadline is purged without a snapshot, so no version survives it — delete is recoverable, expiry is not. Use `memory_merge` when another memory should absorb it: a bare delete leaves every `[[key]]` pointing at it dangling, and `memory_stats` will report the store as damaged. Unsure rather than wrong? Reword it instead.",
        annotations(
            title = "Delete memory",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_delete(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<KeyParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let key = crate::names::Key::new(&p.key).map_err(|e| e.to_string())?;
        let rm_key = key.clone();
        if let Some(remaining) = self
            .with_store("memory_delete", move |s| {
                crate::ops::memory_delete(s, &pen, &rm_key)
            })
            .await?
        {
            tracing::info!(tool = "memory_delete", key = %key, versions = remaining, "memory removed");
            Ok(json_ok(serde_json::json!({
                "status": "removed",
                "key": key,
                "versions_remaining": remaining,
            })))
        } else {
            tracing::warn!(tool = "memory_delete", key = %key, "no such memory");
            Err(format!("no such memory: {key}"))
        }
    }

    #[tool(
        name = "memory_history_search",
        description = "Find the EXACT WORDS in any PAST state of any document — superseded, rewritten or deleted. The axis that answers hashes, keys and negations, where embeddings are blind. \n\nEvery hit is a PAST state, never a current row: it names the key, which version, when it was written, and whether the memory still exists (`orphan` — this is then the only copy of that text). It is never fused into `memory_search`, because mixing deleted text into a live page is the thing this store keeps having to undo.",
        annotations(
            title = "Search memory history",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_history_search(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<HistorySearchParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let limit = p.k.unwrap_or(10).clamp(1, 200);
        let query = p.query.clone();
        let hits = self
            .with_read("memory_history_search", move |s| {
                s.history_search(&query, limit)
            })
            .await?;
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|h| {
                serde_json::json!({
                    "key": h.key,
                    "version": h.n,
                    "written_at": h.written_at,
                    "orphan": h.orphan,
                    "state": "past",
                    "snippet": h.snippet,
                })
            })
            .collect();
        Ok(json_ok(serde_json::json!({ "hits": rows })))
    }

    #[tool(
        name = "memory_history_erase",
        description = "Erase HISTORY — the versions a delete keeps. This is the store's only act that destroys text: `memory_delete` snapshots the row and keeps its versions, so every deleted key still holds its body in full, and a hygiene sweep reduces ROWS while the BYTES stay. \n\n`orphans: true` erases every key whose memory row is gone (the pile that grows by itself), in one transaction, and reports how many keys and versions went. `key: <slug>` erases one, and only if its row is already gone — a live row's history is the only copy of what it said, so delete first, then erase. `keep: <n>` applies retention: keeps the newest N per key and erases older versions, never below 1; an unheld protected lease is refused per key, reported in `refused`. The configured `history_keep` policy sweeps old versions automatically on open, hourly, and by `ellmephant history prune`, without a pen; `memory_history`/`memory_diff` read that retained window. \n\n`confirm: true` is required: nothing can restore this.",
        annotations(
            title = "Erase memory history",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_history_erase(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<HistoryEraseParams>,
    ) -> std::result::Result<String, String> {
        if p.confirm != Some(true) {
            return Err(
                "this destroys text and nothing can restore it: pass `confirm: true`".to_string(),
            );
        }
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        match (p.key, p.orphans.unwrap_or(false), p.keep) {
            (Some(key), false, None) => {
                let key = crate::names::Key::new(&key).map_err(|e| e.to_string())?;
                let done = self
                    .with_store("memory_history_erase", move |s| {
                        let erased = s.erase_history(&key)?;
                        Ok((key.clone(), erased))
                    })
                    .await?;
                Ok(json_ok(serde_json::json!({
                    "status": "erased",
                    "key": done.0,
                    "versions_erased": done.1,
                })))
            }
            (None, true, None) => {
                let (keys, versions) = self
                    .with_store("memory_history_erase", move |s| s.erase_orphan_history())
                    .await?;
                tracing::info!(tool = "memory_history_erase", keys, versions, pen = %pen, "orphan history erased");
                Ok(json_ok(serde_json::json!({
                    "status": "erased",
                    "orphan_keys": keys,
                    "versions_erased": versions,
                })))
            }
            (None, false, Some(keep)) => {
                let actor = pen.clone();
                let report = self
                    .with_store("memory_history_erase", move |s| {
                        s.erase_older_history(keep, &actor)
                    })
                    .await?;
                tracing::info!(
                    tool = "memory_history_erase",
                    keep,
                    keys = report.keys_pruned,
                    versions = report.versions_erased,
                    refused = report.refused.len(),
                    pen = %pen,
                    "old history erased"
                );
                Ok(json_ok(serde_json::to_value(report).map_err(|e| e.to_string())?))
            }
            _ => Err(
                "pass exactly one of `key` (one deleted key), `orphans: true` (all of them), or `keep: N` (retain newest N per key)"
                    .to_string(),
            ),
        }
    }

    #[tool(
        name = "memory_append",
        description = APPEND_DESCRIPTION,
        annotations(
            title = "Append a line",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_append(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<AppendParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let key = crate::names::Key::slug(&p.key);
        let line = p.line;
        let force = p.force.unwrap_or(false);
        let log_key = key.clone();
        let out = self
            .with_store("memory_append", move |s| {
                crate::ops::memory_append(s, &pen, &key, &line, force)
            })
            .await?;
        tracing::info!(
            tool = "memory_append",
            key = %log_key,
            appended = out.appended,
            version = ?out.version,
            "memory appended"
        );
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_fold",
        description = FOLD_DESCRIPTION,
        annotations(
            title = "Fold memory",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_fold(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<FoldParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let from = crate::names::Key::slug(&p.from);
        let into = crate::names::Key::slug(&p.into);
        let log_from = from.clone();
        let log_into = into.clone();
        let out = self
            .with_store("memory_fold", move |s| {
                crate::ops::memory_fold(s, &pen, &from, &into)
            })
            .await?;
        tracing::info!(
            tool = "memory_fold",
            from = %log_from,
            into = %log_into,
            lines = out.integrated.len(),
            changed = out.changed,
            "memory folded"
        );
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_split",
        description = SPLIT_DESCRIPTION,
        annotations(
            title = "Split memory into parts",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn memory_split(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SplitParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let source = crate::names::Key::new(&p.key).map_err(|e| e.to_string())?;
        let parts = p
            .parts
            .into_iter()
            .map(|part| {
                let key = crate::names::Key::new(&part.key).map_err(|e| e.to_string())?;
                Ok(store::consolidator::SplitPart {
                    key,
                    title: part.title,
                    body: part.body,
                    tags: part.tags,
                })
            })
            .collect::<std::result::Result<Vec<_>, String>>()?;
        let log_source = source.clone();
        let out = self
            .with_store("memory_split", move |s| {
                crate::ops::memory_split(s, &pen, &source, parts)
            })
            .await?;
        tracing::info!(
            tool = "memory_split",
            source = %log_source,
            parts = out.parts.len(),
            "memory split"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_rebalance",
        description = REBALANCE_DESCRIPTION,
        annotations(
            title = "Rebalance a fact between memories",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn memory_rebalance(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RebalanceParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let from = crate::names::Key::slug(&p.from);
        let to = crate::names::Key::slug(&p.to);
        let log_from = from.clone();
        let log_to = to.clone();
        let out = self
            .with_store("memory_rebalance", move |s| {
                crate::ops::memory_rebalance(s, &pen, &from, &to, &p.fact)
            })
            .await?;
        tracing::info!(
            tool = "memory_rebalance",
            from = %log_from,
            to = %log_to,
            "fact rebalanced"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_merge",
        description = MERGE_DESCRIPTION,
        annotations(
            title = "Merge memory",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn memory_merge(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MergeParams>,
    ) -> std::result::Result<String, String> {
        let pen = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let from = crate::names::Key::slug(&p.from);
        let into = crate::names::Key::slug(&p.into);
        let log_from = from.clone();
        let log_into = into.clone();
        let out = self
            .with_store("memory_merge", move |s| {
                crate::ops::memory_merge(s, &pen, &from, &into)
            })
            .await?;
        tracing::info!(
            tool = "memory_merge",
            from = %log_from,
            into = %log_into,
            bodies = out.bodies,
            "memories merged"
        );
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_tags_merge",
        description = "Merge one tag into another across the rows that carry `from`, tag-only and in ONE transaction: no body/title change, no re-embed, no version snapshot; sets the row's `edited_by` to the proven pen and `updated` now. Defaults to `dry_run: true` and returns the rows it would change; pass `dry_run: false` to apply. A row carrying BOTH tags (double-tagging) is refused explicitly so the merge cannot hide that bug; protected rows require their live lease. Known false friends (`todo`/`todos`) are refused outright. Use `memory_tag_collisions` to see candidates first.",
        annotations(
            title = "Merge a tag",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_tags_merge(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<TagsMergeParams>,
    ) -> std::result::Result<String, String> {
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let dry_run = p.dry_run.unwrap_or(true);
        let out = self
            .with_store("memory_tags_merge", move |s| {
                crate::ops::memory_tags_merge(s, &caller, &p.from, &p.to, dry_run)
            })
            .await?;
        tracing::info!(
            tool = "memory_tags_merge",
            from = %out.from,
            to = %out.to,
            dry_run = out.dry_run,
            changed = out.changed.len(),
            refused = out.refused.len(),
            "tag merge"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_rename",
        description = "Rename one memory from `key` to `new_key` in ONE transaction, with NO content change: the row keeps identical title, body and tags; every prose `[[key]]` (never inside code spans) is rewritten to `[[new_key]]` and snapshotted first, link-table edges repointed; versions stay addressed under the OLD key. Refuses if `new_key` already exists (a rename is never a merge). Protected rows need their live lease. Reports bodies rewritten, edges repointed and versions retained.",
        annotations(
            title = "Rename memory",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_rename(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RenameParams>,
    ) -> std::result::Result<String, String> {
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths)
            .pen()
            .map_err(|r| r.to_string())?
            .clone();
        let key = crate::names::Key::slug(&p.key);
        let new_key = crate::names::Key::slug(&p.new_key);
        let out = self
            .with_store("memory_rename", move |s| {
                crate::ops::memory_rename(s, &caller, &key, &new_key)
            })
            .await?;
        tracing::info!(
            tool = "memory_rename",
            key = %out.key,
            bodies = out.bodies,
            edges = out.edges,
            "memory renamed"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }
}

fn upsert_reply(outcome: store::MergeOutcome) -> std::result::Result<String, String> {
    if let Some(current) = outcome.conflict {
        return Ok(json_ok(serde_json::json!({
            "status": "conflict",
            "key": outcome.key,
            "current_version": current,
        })));
    }
    let mut reply = serde_json::json!({
        "status": if outcome.created { "created" } else { "updated" },
        "key": outcome.key,
        "queued": outcome.queued,
        "body_chars": outcome.body_chars,
        "links": outcome.links,
        "subject_id": outcome.subject_id,
        "subject_key": outcome.subject_key,
        "subject_created": outcome.subject_created,
    });
    if let Some(matched) = &outcome.subject_match {
        reply["subject_match"] = serde_json::to_value(matched).map_err(|e| e.to_string())?;
    }
    if let Some(embedding) = &outcome.embedding {
        reply["embedding"] = serde_json::json!(embedding);
        reply["indexed"] = serde_json::json!(true);
    }
    if let Some(id) = outcome.from_record {
        reply["from_record"] = serde_json::json!(id);
    }
    if let Some(style) = outcome.style {
        let style = serde_json::to_value(style).map_err(|e| e.to_string())?;
        reply
            .as_object_mut()
            .expect("the reply is an object")
            .insert("style".to_string(), style);
    }
    Ok(json_ok(reply))
}
