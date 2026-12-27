use crate::mcp::context::pen_name;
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SemanticSearchParams>,
    ) -> std::result::Result<String, String> {
        self.run_semantic(p).await.map_err(|e| e.to_string())
    }

    pub(crate) async fn run_semantic(
        &self,
        p: SemanticSearchParams,
    ) -> crate::error::Result<String> {
        let query = p.query.unwrap_or_default();
        if query.trim().is_empty() {
            return Err(crate::error::Error::Invalid(
                "semantic_search needs a `query`".into(),
            ));
        }
        let k = p.k.unwrap_or(5).max(1);
        if p.deleted.unwrap_or(false) {
            let md = p.max_distance;
            let hits = self
                .with_read("semantic_search", move |s| s.search_deleted(&query, k, md))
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
        let fields = Fields::selection(p.fields);
        let log_k = query.clone();
        let qtext = query.clone();
        let started = std::time::Instant::now();
        let bundle = self
            .with_read("semantic_search", move |s| {
                let q = Query {
                    text: Some(qtext.clone()),
                    k,
                    max_distance: p.max_distance.or_else(|| s.default_max_distance()),
                    ..Query::default()
                };
                s.search(&q)
            })
            .await?;
        let json = crate::wire::search::to_wire_json(&bundle, &fields)?;
        log_search(
            Some(&log_k),
            0,
            &bundle,
            None,
            json.len(),
            started.elapsed().as_millis() as u64,
        );
        Ok(json)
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SearchParams>,
    ) -> std::result::Result<String, String> {
        self.run_search(p).await.map_err(|e| e.to_string())
    }

    pub(crate) async fn run_search(&self, mut p: SearchParams) -> crate::error::Result<String> {
        let fields = Fields::selection(std::mem::take(&mut p.fields));
        let wants_usage = fields.wants_usage();
        let log_query = p.query.clone();
        let expand = p.expand.unwrap_or(0);
        let started = std::time::Instant::now();
        let (bundle, short_term) = self
            .with_read("memory_search", move |s| {
                let k = p.k.unwrap_or_else(|| s.default_k());
                let q = query_from(p, k, s.default_max_distance(), wants_usage);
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<ReminisceParams>,
    ) -> std::result::Result<String, String> {
        let reply = self.run_reminisce(p).await.map_err(|e| e.to_string())?;
        serde_json::to_string(&reply).map_err(|e| e.to_string())
    }

    pub(crate) async fn run_reminisce(
        &self,
        p: ReminisceParams,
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
        self.with_read("reminisce", move |s| Ok(s.reminisce(&query, limit, k)))
            .await
    }

    #[tool(
        name = "subject_search",
        description = SUBJECT_SEARCH_DESCRIPTION,
        annotations(
            title = "Search subjects",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn subject_search(
        &self,
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SubjectSearchParams>,
    ) -> std::result::Result<String, String> {
        let query = p.query;
        let prefix = p.prefix;
        let limit = p
            .limit
            .unwrap_or(crate::store::subject::SEARCH_DEFAULT_LIMIT)
            .clamp(1, crate::store::subject::SEARCH_MAX_LIMIT);
        let rows = self
            .with_read("subject_search", move |s| {
                s.subject_search(query.as_deref(), prefix.as_deref(), limit)
            })
            .await?;
        let count = rows.len();
        tracing::info!(
            tool = "subject_search",
            subjects = count,
            "subjects searched"
        );
        Ok(json_ok(serde_json::json!({
            "subjects": rows,
            "count": count,
        })))
    }

    #[tool(
        name = "subject_match",
        description = SUBJECT_MATCH_DESCRIPTION,
        annotations(
            title = "Match subjects by centroid embedding",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn subject_match(
        &self,
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<SubjectMatchParams>,
    ) -> std::result::Result<String, String> {
        let req = p.into_request();
        let matched = self
            .with_read("subject_match", move |s| s.subject_match(req))
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&matched).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_get",
        description = "Pull one memory whole by `key` — the only read that returns a body. Returns `subject_key` and `subject_id` beside `key`: reuse the `subject_key` from the hit you just read in `learn()` (legacy row: subject_id null, subject_key = memory key); if new, a short slug like jane-doe. Pass one key or an array (`key` or `keys`) to read several in request order. Set `audit: true` to return the body without counting a `visit` (default false): hygiene must not make a memory look used. If it shaped your task, `memory_upvote` it. ★ A MISS IS A CLAIM ABOUT THIS STORE, NOT ABOUT THE KEY, and the reply says which: it names the store, how many rows it holds, the schema version, and whether the writer connection agrees it is absent — and if versions exist for the key it says so, so `no such memory` never means `it was never written`. Do not re-write a memory a miss says is absent until you have read that sentence and the one in `memory_history`.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<GetParams>,
    ) -> std::result::Result<String, String> {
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
            let v = self.get_one(&key, p.version, p.audit).await?;
            return serde_json::to_string(&v).map_err(|e| e.to_string());
        }
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            match self.get_one(&key, p.version, p.audit).await {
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
    ) -> std::result::Result<serde_json::Value, String> {
        let lookup_key = crate::names::Key::new(key).map_err(|e| e.to_string())?;
        if let Some(n) = version {
            let lookup = lookup_key.clone();
            let past = self
                .with_read("memory_get", move |s| s.version(&lookup, n))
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
        let mut mem = match self.with_read("memory_get", move |s| s.show(&lookup)).await {
            Ok(found) => found,
            Err(e) => return Err(self.explain_miss(key, e.to_string()).await),
        };
        if !audit && let Some(seen) = self.bump_visit(key) {
            mem.visits = seen;
        }
        tracing::debug!(tool = "memory_get", key = %key, "memory fetched");
        let mut v = serde_json::to_value(&mem).map_err(|e| e.to_string())?;
        if let Some(obj) = v.as_object_mut() {
            obj.insert("_nudge".to_string(), serde_json::json!(GET_NUDGE));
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<HistoryParams>,
    ) -> std::result::Result<String, String> {
        let cap = p.limit.unwrap_or(HISTORY_LIMIT as u32) as usize;
        match p.key {
            Some(key) => {
                let lookup = crate::names::Key::new(&key).map_err(|e| e.to_string())?;
                let rows = self
                    .with_read("memory_history", move |s| s.versions(&lookup))
                    .await?;
                let total = rows.len();
                tracing::debug!(tool = "memory_history", key = %key, total, "history listed");
                Ok(json_ok(serde_json::json!({
                    "key": key,
                    "type": "memory",
                    "count": total,
                    "versions": rows.into_iter().take(cap).collect::<Vec<_>>(),
                })))
            }
            None => {
                let orphans = p.orphans_only;
                let rows = self
                    .with_read("memory_history", move |s| s.version_index(orphans))
                    .await?;
                let total = rows.len();
                Ok(json_ok(serde_json::json!({
                    "type": "memory",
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
        let keys = p
            .keys
            .into_vec()
            .into_iter()
            .map(|k| crate::names::Key::new(&k).map_err(|e| e.to_string()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        upvote_sweep(self, keys).await.map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_backlinks",
        description = "List referrers whose memory body points at `key` with `[[…]]`.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<KeyParams>,
    ) -> std::result::Result<String, String> {
        let key = p.key;
        let lookup = crate::names::Key::new(&key).map_err(|e| e.to_string())?;
        let links = self
            .with_read("memory_backlinks", move |s| s.backlinks(&lookup))
            .await?;
        tracing::debug!(tool = "memory_backlinks", key = %key, count = links.len(), "backlinks");
        backlinks_to_wire_json(&links).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_dangling",
        description = "List every BROKEN `[[…]]` edge as a row: the referrer (`from`), the target that resolves to nothing (`to`), and the kind it was expected in (`to_type`). ★ `memory_stats.dangling` counts DISTINCT MISSING TARGETS, not edges — two bodies pointing at one missing key are `dangling: 1` and TWO rows here, so the count can never tell you which body to repair. Repair by deleting the token, renaming the target, or writing the missing memory; an empty list is the only proof the count is honestly 0.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let audit = self.with_read("memory_dangling", |s| s.dangling()).await?;
        tracing::debug!(
            tool = "memory_dangling",
            edges = audit.dangling.len(),
            targets = audit.targets(),
            "dangling edges"
        );
        crate::wire::links::dangling_to_wire_json(&audit).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_health",
        description = "One call, five numbers, each carrying its definition: `body_chars`, `log_share` (eight operational-log key prefixes), `dup_pairs` (what `memory_dupes` counts: class `duplicate` only, default cosine distance 0.05 — NOT computed in this call; it is `null` with a `suppressed` line naming `memory_dupes`, the exact finder that returns the pairs), `woven` (one link edge, any direction, with `woven_inbound`/`woven_outbound` beside it) and `cold30` (rows older than 30 days that were never read). ★ `suppressed` names any number that could not be computed — `cold30` is `null`, never `0`, when no row is older than 30 days, because `0` would assert 'nothing is cold'; `dup_pairs` is `null`, never `0`, because the finder is budgeted out of this call. Also returns rows, log_chars, dup_pairs_min_distance, cold30_population, tag_distinct, tag_singletons, rows_untagged, edges, edges_per_row and dangling. The shape block reports row body distribution (`body_chars_mean`/`body_chars_median`/`body_chars_p90`, `rows_over_2k`/`rows_over_4k`/`rows_over_8k`), versions per row (`versions_per_row_mean`/`versions_per_row_median`), and `outbound_link_pct`; `versions_7d` aggregates consolidator decision records from the last seven days (`rewritten`, `grown`, `split`, `merged`, `rebalanced`, `created`, `discarded`, before/after size medians and p90) with no keys or text. Read-only, no args, no writes.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let health = self.with_read("memory_health", |s| s.health()).await?;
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
        description = "Read-only digest of the whole store — counts, size, tag/link shape, top tags, usage (`visits`/`times_useful`), top useful, **top cited** (`top_cited`: the top 10 keys by inbound `[[links]]`, with `cited_total` inbound count, `cited_tail` below the cut, `cited_unresolved` edges whose target is missing or expired, and `cited_distribution` buckets `zero`/`one`/`two_to_five`/`six_plus`; `top_cited` sums + `cited_tail` = `cited_total`, and `cited_total` + `cited_unresolved` = `edges`, and each `top_cited` count agrees with `memory_backlinks`), age, and the ENCODE QUEUE (`encode_pending` documents still owing a vector, `encode_failed` those the encoder gave up on, `encode_oldest_s` how long the oldest has waited; `short_term_pending` unencoded short-term rows that are not expired, `short_term_oldest_unencoded_age_s` how long the oldest such row has waited, `null` when none are pending). A non-empty `encode_pending` is normal — a write schedules its document and returns; a growing `encode_oldest_s` means the worker is not keeping up. ★ `dangling` is a count of DISTINCT MISSING TARGETS, not edges: `memory_dangling` is the finder that names each broken edge. ★ `linked`/`orphans` follow the edge table PLUS the target deadline: an edge to a MISSING key still counts (the row is linked; the target is counted in `dangling`), an edge to an expired target does NOT (the row is an orphan). `memory_health.woven` is the narrower count (both ends live, memory link kind only), so linked >= woven and `linked_not_woven` is the difference (its keys in `linked_not_woven_keys`) — read `linked_definition`/`orphans_definition` in the reply (soma/ellmephant#372).",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<StatsParams>,
    ) -> std::result::Result<String, String> {
        let with_tags = p.tags.unwrap_or(false);
        let stats = self
            .with_read("memory_stats", move |s| s.stats(with_tags))
            .await?;
        tracing::info!(tool = "memory_stats", memories = stats.memories, "stats");
        serde_json::to_string(&stats).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_garbage",
        description = "Rank the rows most likely to be garbage — a REVIEW QUEUE, never a delete list. Read-only, no encoder, one query; its counters are correlated subqueries per row, so this is a sweep-time call, not a hot-path one. ★ The score (0-100) is additive and fully decomposed beside every row (`components`: age, silence, unlinked, isolated, unmaintained, untagged, optional text), so the ranking can be argued with rather than trusted. Signals come from the tables only: upvotes, distinct inbound/outbound links, version snapshots, tags. Hard exclusions (never returned unless `include_protected`): 5+ votes or 3+ inbound links. Defaults: `min_score` 60, `age_min_days` 21, 0.3 points/day after the floor, `max_votes` 0, `max_in_links` 0. `visits` is returned as evidence and NEVER scored — it counts automation, not interest. `likely_verb` is a proposal (`read` is a complete answer); this call changes nothing. The reply states the true `total` before `limit`; an empty list means no nomination, never that the store is clean.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<GarbageParams>,
    ) -> std::result::Result<String, String> {
        let args = p.args();
        let report = self
            .with_read("memory_garbage", move |s| s.garbage(&args))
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<DupesParams>,
    ) -> std::result::Result<String, String> {
        let max_distance = p.max_distance.unwrap_or(store::dupes::DEFAULT_MAX_DISTANCE);
        let limit = p.limit.unwrap_or(DUPES_LIMIT);
        if p.plan.unwrap_or(false) {
            let plan = self
                .with_read("memory_dupes", move |s| s.dupes_plan(max_distance, limit))
                .await?;
            tracing::info!(
                tool = "memory_dupes",
                plan = true,
                steps = plan.steps.len(),
                refused = plan.refused.len(),
                max_distance,
                "dupes plan"
            );
            return crate::wire::dupes::plan_to_wire_json(&plan).map_err(|e| e.to_string());
        }
        let pairs = self
            .with_read("memory_dupes", move |s| s.dupes(max_distance, limit))
            .await?;
        tracing::info!(
            tool = "memory_dupes",
            pairs = pairs.len(),
            max_distance,
            "dupes"
        );
        crate::wire::dupes::to_wire_json(&pairs).map_err(|e| e.to_string())
    }

    #[tool(
        name = "memory_tag_collisions",
        description = "Audit tags for mechanical collisions: groups whose tags differ only by case, singular/plural (`s`/`es`/`ies`), or edit distance <= 1, with counts and row keys. Pure string work, no judgements and no semantic synonyms. Known false friends are reported separately in `excluded` (`todo`/`todos`); double-tagging — a row carrying BOTH tags of a pair — is reported as its own `double_tagged` class, never hidden by a merge. Read-only.",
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
        _ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(_): Parameters<ListParams>,
    ) -> std::result::Result<String, String> {
        let out = self
            .with_read("memory_tag_collisions", move |s| s.tag_collisions())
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
        description = "Rebuild the `[[link]]` graph from every memory body — NO model, NO queue, milliseconds. Edge derivation happens at \
                       write time, so a textual rewrite (rename, merge), a parser change, or an \
                       older binary can leave edges the bodies no longer imply. \
                       `memory_reembed` repairs the same thing but loads the model and queues the \
                       whole store; run this first, and check `memory_stats` for `dangling` \
                       afterwards. Returns `rows` visited and `edges` the graph now holds.",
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
        subject_key: p.subject_key,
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
        min_age_days: p.min_age_days,
        title: p.title,
        status: p.status,
        usage: wants_usage,
    }
}
