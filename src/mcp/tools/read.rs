use crate::mcp::context::{pen_name, reader_of};
use crate::mcp::*;
use crate::search::Query;
use crate::store::{self};
use crate::wire::links::backlinks_to_wire_json;
use crate::wire::search::Fields;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

const GET_BATCH_LIMIT: usize = 50;

#[tool_router(router = read_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "memory_unowned",
        description = "List the LOST-OWNER anomalies (rows whose `owner IS NULL`), newest first, with why each is ownerless: `unrecorded` (no currently existing pen is named as author) or `lost-owner` (an author is named but the row lost its owner). A deliberate commons row is not listed: it is owned by the `commons` sentinel and is deliberately writable by every pen. These rows are anomalies and are not writable by any pen until CLAIMED: adopt one to give it an owner. Use it after `memory_stats` says how many; a count without a list gets quoted and never acted on. ★ The reply states `scope_info` (`over the N rows you can see`); an empty list is only about your scope.",
        annotations(
            title = "Rows nobody owns",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_unowned(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<UnownedParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let limit = p.limit.unwrap_or(50).clamp(1, 500);
        let (rows, scope_info) = self
            .with_read("memory_unowned", reader, move |s| {
                Ok((s.unowned(limit)?, s.scope_info()?))
            })
            .await?;
        Ok(json_ok(serde_json::json!({
            "scope_info": scope_info,
            "rows": rows,
        })))
    }

    #[tool(
        name = "semantic_search",
        description = SEMANTIC_SEARCH_DESCRIPTION,
        annotations(
            title = "Semantic search (all types)",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn semantic_search(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SemanticSearchParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        self.run_semantic(p, reader)
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn run_semantic(
        &self,
        p: SemanticSearchParams,
        reader: crate::store::audience::Reader,
    ) -> crate::error::Result<String> {
        let query = p.query.unwrap_or_default();
        if query.trim().is_empty() {
            return Err(crate::error::Error::Invalid(
                "semantic_search needs a `query`".into(),
            ));
        }
        let k = p.k.unwrap_or(5).max(1);
        let log_query = query.clone();
        if p.deleted.unwrap_or(false) {
            let md = p.max_distance;
            let hits = self
                .with_read("semantic_search", reader.clone(), move |s| {
                    s.search_deleted(&query, k, md)
                })
                .await?;
            let hits: Vec<serde_json::Value> = hits
                .into_iter()
                .map(|t| {
                    serde_json::json!({
                        "type": t.kind,
                        "key": t.key,
                        "distance": t.distance,
                        "deleted_at": t.deleted_at,
                    })
                })
                .collect();
            tracing::info!(
                tool = "semantic_search",
                deleted = true,
                hits = hits.len(),
                "graveyard searched"
            );
            return Ok(serde_json::to_string(
                &serde_json::json!({ "deleted": true, "hits": hits }),
            )?);
        }
        if let Some(kind) = p.doc_type.as_deref() {
            let kind = kind.trim().to_string();
            if kind != "memory" {
                let probe = kind.clone();
                let n = self
                    .with_read("semantic_search", reader.clone(), move |s| {
                        s.vectors_of(&probe)
                    })
                    .await?;
                if n == 0 {
                    return Err(crate::error::Error::Invalid(format!(
                        "no `{kind}` documents are indexed yet — this store can only search by \
meaning over the kinds that have vectors (memory does). Ask for one, or omit `type`."
                    )));
                }
            }
        }
        let _ = log_query;
        let params = SearchParams {
            query: Some(query),
            pattern: None,
            mode: None,
            k: Some(k),
            max_distance: p.max_distance,
            semantic_only: None,
            expand: None,
            tags: Vec::new(),
            min_chars: None,
            max_chars: None,
            created_after: None,
            created_before: None,
            updated_after: None,
            updated_before: None,
            key: None,
            key_prefix: None,
            orphans: None,
            untagged: None,
            never_voted: None,
            never_edited: None,
            min_votes: None,
            max_votes: None,
            min_in_links: None,
            max_in_links: None,
            min_out_links: None,
            max_out_links: None,
            in_preload: None,
            min_age_days: None,
            title: None,
            status: None,
            fields: p.fields,
        };
        self.run_search(params, reader).await
    }

    #[tool(
        name = "memory_search",
        description = SEARCH_DESCRIPTION,
        annotations(
            title = "Search memory",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_search(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SearchParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        self.run_search(p, reader).await.map_err(|e| e.to_string())
    }

    pub(crate) async fn run_search(
        &self,
        mut p: SearchParams,
        reader: crate::store::audience::Reader,
    ) -> crate::error::Result<String> {
        let fields = Fields::selection(std::mem::take(&mut p.fields));
        let wants_usage = fields.wants_usage();
        let log_query = p.query.clone();
        let expand = p.expand.unwrap_or(0);
        let started = std::time::Instant::now();
        let (bundle, short_term) = self
            .with_read("memory_search", reader.clone(), move |s| {
                let q = query_from(p, s.default_k(), s.default_max_distance(), wants_usage);
                s.search_with_short_term(&q)
            })
            .await?;
        let json = crate::wire::search::to_wire_json_with_short_term(
            &bundle,
            &fields,
            short_term.as_ref(),
        )?;
        log_search(
            log_query.as_deref(),
            expand,
            &bundle,
            short_term.as_ref(),
            json.len(),
            started.elapsed().as_millis() as u64,
        );
        Ok(json)
    }

    #[tool(
        name = "reminisce",
        description = REMINISCE_DESCRIPTION,
        annotations(
            title = "Reminisce (short-term first)",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn reminisce(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ReminisceParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let reply = self
            .run_reminisce(p, reader)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&reply).map_err(|e| e.to_string())
    }

    pub(crate) async fn run_reminisce(
        &self,
        p: ReminisceParams,
        reader: crate::store::audience::Reader,
    ) -> crate::error::Result<crate::store::reminisce::Reply> {
        let query = p.query.trim().to_string();
        if query.is_empty() {
            return Err(crate::error::Error::Invalid(
                "reminisce needs a `query`".into(),
            ));
        }
        let limit = p.limit.unwrap_or(crate::store::reminisce::DEFAULT_LIMIT);
        if limit == 0 {
            return Err(crate::error::Error::Invalid(
                "reminisce `limit` must be at least 1".into(),
            ));
        }
        let k = p.k;
        self.with_read("reminisce", reader, move |s| {
            Ok(s.reminisce(&query, limit, k))
        })
        .await
    }

    #[tool(
        name = "memory_get",
        description = "Pull one memory whole by `key` — the only read that returns a body. Pass one key or an array (`key` or `keys`) to read several in request order. Set `audit: true` to return the body without counting a `visit` (default false): hygiene must not make a memory look used. If it shaped your task, `memory_upvote` it. ★ A MISS IS A CLAIM ABOUT THIS READER IN THIS STORE, NOT ABOUT THE KEY, and the reply says which: it names the store, how many rows you can see, the schema version, and whether the writer connection agrees you cannot see it — and if versions exist for the key it says so, so `no such memory` never means `it was never written`. Do not re-write a memory a miss says is absent until you have read that sentence and the one in `memory_history`.",
        annotations(
            title = "Get memory",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_get(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<GetParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let (keys, batch) = match p.key {
            OneOrMany::One(key) => (vec![key], false),
            OneOrMany::Many(keys) => {
                if keys.is_empty() {
                    return Err("memory_get `keys` must name at least one key".into());
                }
                if keys.len() > GET_BATCH_LIMIT {
                    return Err(format!(
                        "memory_get accepts at most {GET_BATCH_LIMIT} keys per call"
                    ));
                }
                (keys, true)
            }
        };
        if !batch {
            let key = keys.into_iter().next().expect("one key");
            let v = self.get_one(&key, p.version, p.audit, reader).await?;
            return serde_json::to_string(&v).map_err(|e| e.to_string());
        }
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            match self.get_one(&key, p.version, p.audit, reader.clone()).await {
                Ok(v) => out.push(v),
                Err(e) => out.push(serde_json::json!({ "key": key, "error": e })),
            }
        }
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    async fn get_one(
        &self,
        key: &str,
        version: Option<i64>,
        audit: bool,
        reader: crate::store::audience::Reader,
    ) -> std::result::Result<serde_json::Value, String> {
        let lookup_key = crate::names::Key::new(key).map_err(|e| e.to_string())?;
        if let Some(n) = version {
            let lookup = lookup_key.clone();
            let past = self
                .with_read("memory_get", reader, move |s| s.version(&lookup, n))
                .await?
                .ok_or_else(|| format!("no version {n} for {key}"))?;
            let mut v = serde_json::to_value(&past).map_err(|e| e.to_string())?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("version".to_string(), serde_json::json!(n));
                obj.insert("_nudge".to_string(), serde_json::json!(GET_NUDGE));
            }
            return Ok(v);
        }
        let lookup = lookup_key;
        let (mut mem, relation) = match self
            .with_read("memory_get", reader.clone(), move |s| {
                let mem = s.show(&lookup)?;
                let relation = s.owner_relation(&mem);
                Ok((mem, relation))
            })
            .await
        {
            Ok(found) => found,
            Err(e) => return Err(self.explain_miss(key, e.to_string(), reader).await),
        };
        if !audit && let Some(seen) = self.bump_visit(key) {
            mem.visits = seen;
        }
        tracing::debug!(tool = "memory_get", key = %key, "memory fetched");
        let mut v = serde_json::to_value(&mem).map_err(|e| e.to_string())?;
        if let Some(obj) = v.as_object_mut() {
            obj.insert("_nudge".to_string(), serde_json::json!(GET_NUDGE));
            if let Some(walk) = relation {
                obj.insert("owner_relation".to_string(), serde_json::json!(walk));
            }
        }
        Ok(v)
    }

    #[tool(
        name = "memory_history",
        description = HISTORY_DESCRIPTION,
        annotations(
            title = "Memory history",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_history(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<HistoryParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let cap = p.limit.unwrap_or(HISTORY_LIMIT as u32) as usize;
        match p.key {
            Some(key) => {
                let lookup = crate::names::Key::new(&key).map_err(|e| e.to_string())?;
                let rows = self
                    .with_read("memory_history", reader.clone(), move |s| {
                        s.versions(&lookup)
                    })
                    .await?;
                let total = rows.len();
                tracing::debug!(tool = "memory_history", key = %key, total, "history listed");
                Ok(json_ok(serde_json::json!({
                    "key": key,
                    "count": total,
                    "versions": rows.into_iter().take(cap).collect::<Vec<_>>(),
                })))
            }
            None => {
                let orphans = p.orphans_only;
                let rows = self
                    .with_read("memory_history", reader.clone(), move |s| {
                        s.version_index(orphans)
                    })
                    .await?;
                let total = rows.len();
                Ok(json_ok(serde_json::json!({
                    "count": total,
                    "keys": rows.into_iter().take(cap).collect::<Vec<_>>(),
                })))
            }
        }
    }

    #[tool(
        name = "memory_upvote",
        description = UPVOTE_DESCRIPTION,
        annotations(
            title = "Upvote memory",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn memory_upvote(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<KeysParams>,
    ) -> std::result::Result<String, String> {
        pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let keys = p
            .keys
            .into_vec()
            .into_iter()
            .map(|k| crate::names::Key::new(&k).map_err(|e| e.to_string()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        upvote_sweep(self, reader, keys)
            .await
            .map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_backlinks",
        description = "List memories whose body point at `key` with `[[…]]`.",
        annotations(
            title = "Backlinks",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_backlinks(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<KeyParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let key = p.key;
        let lookup = crate::names::Key::new(&key).map_err(|e| e.to_string())?;
        let links = self
            .with_read("memory_backlinks", reader.clone(), move |s| {
                s.backlinks(&lookup)
            })
            .await?;
        tracing::debug!(tool = "memory_backlinks", key = %key, count = links.len(), "backlinks");
        backlinks_to_wire_json(&links).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_dangling",
        description = "List every BROKEN `[[…]]` edge as a row: the referrer (`from`), the target that resolves to nothing (`to`), and the table it was expected in (`to_type`). ★ Read through the caller's own Reader: an edge is only listed when its REFERRER is visible to you, so a private note's broken links are not reported to anyone else. A target that exists but whose audience excludes you is neither dangling nor healthy — it is absent from this list, and a maintenance reader sees it in `withheld` instead. ★ `memory_stats.dangling` counts DISTINCT MISSING TARGETS, not edges — two bodies pointing at one missing key are `dangling: 1` and TWO rows here, so the count can never tell you which body to repair. Repair by deleting the token, renaming the target, or writing the missing memory; an empty list is the only proof the count is honestly 0. ★ The reply states `scope_info` (`over the N rows you can see`); an empty list means no visible broken edge, never that the store is clean. Detection runs globally and a finding is shown only to a reader who can see its referrer.",
        annotations(
            title = "Dangling links",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_dangling(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let audit = self
            .with_read("memory_dangling", reader, |s| s.dangling())
            .await?;
        tracing::debug!(
            tool = "memory_dangling",
            edges = audit.dangling.len(),
            targets = audit.targets(),
            withheld = audit.withheld.as_ref().map(|w| w.len()).unwrap_or_default(),
            "dangling edges"
        );
        crate::wire::links::dangling_to_wire_json(&audit).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_health",
        description = "One call, five numbers, each carrying its definition: `body_chars`, `log_share` (eight operational-log key prefixes), `dup_pairs` (what `memory_dupes` counts: class `duplicate` only, default cosine distance 0.05 — NOT computed in this call; it is `null` with a `suppressed` line naming `memory_dupes`, the exact finder that returns the pairs), `woven` (one link edge, any direction, with `woven_inbound`/`woven_outbound` beside it) and `cold30` (visible rows older than 30 days that were never read). ★ These numbers are VISIBLE-scoped: they are computed through the caller's own Reader and the response says `scope: \"visible\"`; no store total is reported (shape (a), decided 2026-11-14). `suppressed` names any number that could not be computed — `cold30` is `null`, never `0`, when no visible row is older than 30 days, because `0` would assert 'nothing is cold'; `dup_pairs` is `null`, never `0`, because the finder is budgeted out of this call. Also returns rows, log_chars, dup_pairs_min_distance, cold30_population, tag_distinct, tag_singletons, rows_untagged, edges, edges_per_row and dangling. The shape block reports visible row body distribution (`body_chars_mean`/`body_chars_median`/`body_chars_p90`, `rows_over_2k`/`rows_over_4k`/`rows_over_8k`), versions per row (`versions_per_row_mean`/`versions_per_row_median`), and `outbound_link_pct`; `versions_7d` aggregates consolidator decision records from the last seven days (`rewritten`, `grown`, `split`, `merged`, `rebalanced`, `created`, `discarded`, before/after size medians and p90) with no keys or text. `scope_info` states the scope in words (`over the N rows you can see`); these numbers describe that view, never the whole store. Read-only, no args, no writes.",
        annotations(
            title = "Memory health (five numbers)",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_health(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let health = self
            .with_read("memory_health", reader, |s| s.health())
            .await?;
        tracing::info!(
            tool = "memory_health",
            rows = health.rows,
            log_share = ?health.log_share,
            dup_pairs = health.dup_pairs,
            woven = ?health.woven,
            cold30 = ?health.cold30,
            "health"
        );
        serde_json::to_string(&health).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_stats",
        description = "Read-only digest of the whole store — counts, size, tag/link shape, top tags, usage (`visits`/`times_useful`), top useful, **top cited** (`top_cited`: the top 10 visible keys by inbound `[[links]]` from visible referrers, with `cited_total` inbound count, `cited_tail` below the cut, `cited_unresolved` edges whose target is missing/expired/hidden, and `cited_distribution` buckets `zero`/`one`/`two_to_five`/`six_plus`; `top_cited` sums + `cited_tail` = `cited_total`, and `cited_total` + `cited_unresolved` = `edges`, and each `top_cited` count agrees with `memory_backlinks`), age, and the ENCODE QUEUE (`encode_pending` documents still owing a vector, `encode_failed` those the encoder gave up on, `encode_oldest_s` how long the oldest has waited; `short_term_pending` unencoded short-term rows that are not expired, `short_term_oldest_unencoded_age_s` how long the oldest such row has waited, `null` when none are pending). A non-empty `encode_pending` is normal — a write schedules its document and returns; a growing `encode_oldest_s` means the worker is not keeping up. ★ Reader-scoped counts are VISIBLE-scoped; `scope` carries `{reader, sees_all}` over the N rows you can see, and a paired `*_total` field appears only when the store-wide total differs (never hidden content). Store-wide fields (`db_bytes`, `schema`, `encode_pending`, `encode_failed`, `encode_oldest_s`, `short_term_pending`, `short_term_oldest_unencoded_age_s`) stay single-valued. ★ `dangling` is a count of DISTINCT MISSING TARGETS, not edges: `memory_dangling` is the finder that names each broken edge. ★ `linked`/`orphans` follow the edge table PLUS target visibility: an edge to a MISSING key still counts (the row is linked; the target is counted in `dangling`), an edge to a hidden or expired target does NOT (the row is an orphan). `memory_health.woven` is the narrower count (both ends visible, memory link kind only), so linked >= woven and `linked_not_woven` is the difference (its keys in `linked_not_woven_keys`; `linked_not_woven_total` when a total differs) — read `linked_definition`/`orphans_definition` in the reply (soma/ellmephant#372).",
        annotations(
            title = "Store stats",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_stats(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<StatsParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let with_tags = p.tags.unwrap_or(false);
        let stats = self
            .with_read("memory_stats", reader.clone(), move |s| s.stats(with_tags))
            .await?;
        tracing::info!(tool = "memory_stats", memories = stats.memories, "stats");
        serde_json::to_string(&stats).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_garbage",
        description = "Rank the rows most likely to be garbage — a REVIEW QUEUE, never a delete list. Read-only, no encoder, one query; its counters are correlated subqueries per row, so this is a sweep-time call, not a hot-path one. ★ The score (0-100) is additive and fully decomposed beside every row (`components`: age, silence, unlinked, isolated, unmaintained, untagged, optional text), so the ranking can be argued with rather than trusted. Signals come from the tables only: upvotes, distinct inbound/outbound links, version snapshots, tags, project preload. Hard exclusions (never returned unless `include_protected`): in a project preload, 5+ votes, 3+ inbound links. Defaults: `min_score` 60, `age_min_days` 21, 0.3 points/day after the floor, `max_votes` 0, `max_in_links` 0. `visits` is returned as evidence and NEVER scored — it counts automation, not interest. `likely_verb` is a proposal (`read` is a complete answer); this call changes nothing. VISIBLE-scoped: `scope: \"visible\"`, `scope_info` states `over the N rows you can see`, and the reply states the true `total` before `limit`; an empty list means no visible nomination, never that the store is clean.",
        annotations(
            title = "Likely garbage (ranked)",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_garbage(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<GarbageParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let args = p.args();
        let report = self
            .with_read("memory_garbage", reader, move |s| s.garbage(&args))
            .await?;
        tracing::debug!(
            tool = "memory_garbage",
            total = report.total,
            returned = report.returned,
            "garbage ranked"
        );
        crate::wire::garbage::to_wire_json(&report).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_style",
        description = "Find rows whose BODY is not in the written smart-caveman style — one ruler, shared with the advisory `style` on writes. Read-only, no encoder, no writes. ★ Three rules, each a stated threshold: `glue` (droppable stopwords above 30% of all tokens, judged from 40 tokens up), `filler` (2+ hedge phrases), `markup` (bold `**`, or a line starting `#`). Code spans, blockquotes, quoted speech and `[[links]]` count as evidence, not glue; identity rows (`self:*`, `self-<pen>`, `agent-bootstrap`) are prose by design and are never returned. ★ A row here is a nomination for an EDIT, never a delete: style is authored, not administered. Every row carries a 0-100 `score`, its `reasons` and the `metrics` that produced them, so the number can be argued with. VISIBLE-scoped; `scope_info` states `over the N rows you can see` and `total` is the true count before `limit`; an empty list means no visible row over threshold, never that the store is clean.",
        annotations(
            title = "Style drift (ranked)",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_style(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<StyleParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let limit = p.limit.unwrap_or(crate::store::style::DEFAULT_LIMIT);
        let report = self
            .with_read("memory_style", reader, move |s| s.style(limit))
            .await?;
        tracing::debug!(
            tool = "memory_style",
            total = report.total,
            returned = report.returned,
            "style drift ranked"
        );
        crate::wire::style::to_wire_json(&report).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_dupes",
        description = DUPES_DESCRIPTION,
        annotations(
            title = "Find duplicates",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_dupes(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<DupesParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let max_distance = p.max_distance.unwrap_or(store::dupes::DEFAULT_MAX_DISTANCE);
        let limit = p.limit.unwrap_or(DUPES_LIMIT);
        if p.plan.unwrap_or(false) {
            let (plan, scope) = self
                .with_read("memory_dupes", reader.clone(), move |s| {
                    Ok((s.dupes_plan(max_distance, limit)?, s.scope_info()?))
                })
                .await?;
            tracing::info!(
                tool = "memory_dupes",
                plan = true,
                steps = plan.steps.len(),
                refused = plan.refused.len(),
                max_distance,
                "dupes plan"
            );
            return crate::wire::dupes::plan_to_wire_json_scoped(&plan, Some(&scope))
                .map_err(|e| e.to_string());
        }
        let (pairs, scope) = self
            .with_read("memory_dupes", reader.clone(), move |s| {
                Ok((s.dupes(max_distance, limit)?, s.scope_info()?))
            })
            .await?;
        tracing::info!(
            tool = "memory_dupes",
            pairs = pairs.len(),
            max_distance,
            "dupes"
        );
        crate::wire::dupes::to_wire_json_scoped(&pairs, Some(&scope)).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_triage_list",
        description = "List the latest READ verdict per memory pair from `memory_triage`, newest first. Read-only and VISIBLE-scoped: a pair is listed only while both memories are visible to this caller's Reader; `stale` is recomputed from the current title+body hashes on every call. `stale: true` returns only verdicts whose recorded hashes no longer match the current texts (the pair needs re-reading); `stale: false` only fresh verdicts; omit for both. `scope_info` states `over the N rows you can see`, and the reply states the true `total` before `limit`. A rename changes a pair's address, so its old verdict is no longer listed here (rewriting triage keys on rename belongs to #256).",
        annotations(
            title = "List triage verdicts",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_triage_list(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<TriageListParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let stale = p.stale;
        let limit = p
            .limit
            .unwrap_or(store::triage::DEFAULT_LIMIT)
            .clamp(1, store::triage::MAX_LIMIT);
        let out = self
            .with_read("memory_triage_list", reader, move |s| {
                s.triage_list(stale, limit)
            })
            .await?;
        tracing::info!(
            tool = "memory_triage_list",
            total = out.total,
            returned = out.returned,
            "triage verdicts listed"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_tag_collisions",
        description = "Audit visible tags for mechanical collisions: groups whose tags differ only by case, singular/plural (`s`/`es`/`ies`), or edit distance <= 1, with counts and row keys. Pure string work, no judgements and no semantic synonyms. Known false friends are reported separately in `excluded` (`todo`/`todos`); double-tagging — a row carrying BOTH tags of a pair — is reported as its own `double_tagged` class, never hidden by a merge. Read-only, VISIBLE-scoped through the caller's Reader; detection runs globally and a collision involving a row you cannot see is absent, never redacted. `scope_info` states `over the N rows you can see`.",
        annotations(
            title = "Find tag collisions",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_tag_collisions(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ListParams>,
    ) -> std::result::Result<String, String> {
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let out = self
            .with_read("memory_tag_collisions", reader, move |s| s.tag_collisions())
            .await?;
        tracing::info!(
            tool = "memory_tag_collisions",
            pairs = out.pairs.len(),
            double_tagged = out.double_tagged.len(),
            "tag collisions found"
        );
        Ok(json_ok(
            serde_json::to_value(&out).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "memory_reembed",
        description = REEMBED_DESCRIPTION,
        annotations(
            title = "Re-embed store",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_reembed(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ListParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let report = self
            .with_store("memory_reembed", move |s| s.reembed())
            .await?;
        tracing::info!(
            tool = "memory_reembed",
            pen = %pen,
            queued = report.queued,
            dim = report.dim,
            rebuilt = report.rebuilt,
            model = %report.model,
            "queued a re-embed of the store"
        );
        Ok(json_ok(serde_json::json!({
            "status": "queued",
            "queued": report.queued,
            "dim": report.dim,
            "rebuilt": report.rebuilt,
            "model": report.model,
        })))
    }

    #[tool(
        name = "memory_reparse",
        description = "Rebuild the `[[link]]` graph from every memory body — NO model, NO queue, \
                       milliseconds. Edge derivation happens at write time, so a textual rewrite \
                       (rename, merge), a parser change, or an older binary can leave edges the \
                       bodies no longer imply. `memory_reembed` repairs the same thing but loads the \
                       model and queues the whole store; run this first, and check `memory_stats` \
                       for `dangling` afterwards. Returns `rows` visited and `edges` the graph now \
                       holds.",
        annotations(
            title = "Re-parse link graph",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_reparse(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ListParams>,
    ) -> std::result::Result<String, String> {
        let pen = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let report = self
            .with_store("memory_reparse", move |s| s.reparse())
            .await?;
        tracing::info!(
            tool = "memory_reparse",
            pen = %pen,
            rows = report.rows,
            edges = report.edges,
            "re-parsed the link graph"
        );
        Ok(json_ok(serde_json::json!({
            "status": "reparsed",
            "rows": report.rows,
            "edges": report.edges,
        })))
    }

    #[tool(
        name = "tool_sets",
        description = "The index of the tool catalogue: `core` (served by default) and the named `sets` that can be loaded on demand, with one-line `notes`. Read-only, no arguments; read it before asking for a set.",
        annotations(
            title = "Tool sets index",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_sets(&self) -> std::result::Result<String, String> {
        Ok(json_ok(crate::mcp::tool_sets_json()))
    }
}

fn query_from(p: SearchParams, k: usize, max_distance: Option<f32>, wants_usage: bool) -> Query {
    Query {
        text: p.query,
        pattern: p.pattern,
        mode: p.mode.map(MatchModeParam::to_mode).unwrap_or_default(),
        k,
        max_distance: p.max_distance.or(max_distance),
        semantic_only: p.semantic_only.unwrap_or(false),
        expand: p.expand.unwrap_or(0),
        tags: p.tags,
        min_chars: p.min_chars,
        max_chars: p.max_chars,
        created_after: p.created_after,
        created_before: p.created_before,
        updated_after: p.updated_after,
        updated_before: p.updated_before,
        key: p.key,
        key_prefix: p.key_prefix.unwrap_or(false),
        orphans: p.orphans.unwrap_or(false),
        untagged: p.untagged.unwrap_or(false),
        never_voted: p.never_voted.unwrap_or(false),
        never_edited: p.never_edited.unwrap_or(false),
        min_votes: p.min_votes,
        max_votes: p.max_votes,
        min_in_links: p.min_in_links,
        max_in_links: p.max_in_links,
        min_out_links: p.min_out_links,
        max_out_links: p.max_out_links,
        in_preload: p.in_preload.unwrap_or(false),
        min_age_days: p.min_age_days,
        title: p.title,
        status: p.status,
        usage: wants_usage,
    }
}
