use super::*;

pub async fn memory_get(
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let version = match params.parse_as::<i64>("version") {
        Ok(v) => v,
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let audit = match params.parse_as::<bool>("audit") {
        Ok(v) => v.unwrap_or(false),
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    if let Some(n) = version {
        let lookup = lookup.clone();
        return match server
            .with_read("memory_get", reader.clone(), move |s| s.version(&lookup, n))
            .await
        {
            Ok(Some(past)) => present(
                StatusCode::OK,
                json,
                &MemoryCard {
                    mem: &past,
                    relation: None,
                    version: Some(n),
                },
            ),
            Ok(None) => Err(ApiError::not_found(
                json,
                format!("no such version: {key} {n}"),
            )),
            Err(e) => Err(ApiError::store(json, e)),
        };
    }
    match server
        .with_read("memory_get", reader, move |s| {
            let mem = s.show(&lookup)?;
            let relation = s.owner_relation(&mem);
            Ok((mem, relation))
        })
        .await
    {
        Ok((mut mem, relation)) => {
            if !audit && let Some(seen) = server.bump_visit(&key) {
                mem.visits = seen;
            }
            present(
                StatusCode::OK,
                json,
                &MemoryCard {
                    mem: &mem,
                    relation: relation.as_deref(),
                    version: None,
                },
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn unowned(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let limit = params
        .parse_as::<i64>("limit")
        .map(|v| v.unwrap_or(50))
        .unwrap_or(50)
        .clamp(1, 500);
    match server
        .with_read("memory_unowned", reader_from(&caller), move |s| {
            Ok((s.unowned(limit)?, s.scope_info()?))
        })
        .await
    {
        Ok((rows, scope_info)) => present(
            StatusCode::OK,
            json,
            &report(
                (rows, scope_info),
                |(rows, scope_info)| {
                    serde_json::json!({ "scope_info": scope_info, "rows": rows }).to_string()
                },
                |(rows, scope_info)| {
                    let mut out = format!("scope — {}\n", scope_info.statement);
                    for r in rows {
                        out.push_str(&format!(
                            "  {}  {:<12} {:<10} {}\n",
                            r.key, r.why, r.asserted_by, r.created
                        ));
                    }
                    if rows.is_empty() {
                        out.push_str("  (no ownerless rows)\n");
                    }
                    out
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn backlinks(
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let json = Params::parse(raw.as_deref()).json();
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    match server
        .with_read("memory_backlinks", reader, move |s| s.backlinks(&lookup))
        .await
    {
        Ok(rows) => {
            let wire = backlinks_to_wire_json(&rows).map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("backlinks", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn dangling(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let reader = reader_from(&caller);
    match server
        .with_read("memory_dangling", reader, |s| s.dangling())
        .await
    {
        Ok(audit) => {
            let wire = dangling_to_wire_json(&audit).map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("dangling", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn history(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let cap = match params.parse_as::<u32>("limit") {
        Ok(v) => v.unwrap_or(HISTORY_LIMIT as u32) as usize,
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let orphans_only = params.flag("orphans_only");
    match params.maybe("key") {
        Some(key) => {
            let lookup = crate::names::Key::new(key).map_err(|e| ApiError::store(json, e))?;
            match server
                .with_read("memory_history", reader.clone(), move |s| {
                    s.versions(&lookup)
                })
                .await
            {
                Ok(rows) => {
                    let total = rows.len();
                    let wire = serde_json::json!({
                        "key": key,
                        "count": total,
                        "versions": rows.into_iter().take(cap).collect::<Vec<_>>(),
                    })
                    .to_string();
                    present(StatusCode::OK, json, &Table::new("versions", wire))
                }
                Err(e) => Err(ApiError::store(json, e)),
            }
        }
        None => match server
            .with_read("memory_history", reader, move |s| {
                s.version_index(orphans_only)
            })
            .await
        {
            Ok(rows) => {
                let total = rows.len();
                let wire = serde_json::json!({
                    "count": total,
                    "keys": rows.into_iter().take(cap).collect::<Vec<_>>(),
                })
                .to_string();
                present(StatusCode::OK, json, &Table::new("history", wire))
            }
            Err(e) => Err(ApiError::store(json, e)),
        },
    }
}

pub async fn search(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let search = match search_params(&params) {
        Ok(p) => p,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server.run_search(search, reader).await {
        Ok(wire) => present(StatusCode::OK, json, &Table::new("hits", wire)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn reminisce(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let limit = match params.parse_as::<usize>("limit") {
        Ok(v) => v,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let k = match params.parse_as::<usize>("k") {
        Ok(v) => v,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let query = params
        .maybe("query")
        .or_else(|| params.maybe("q"))
        .unwrap_or("")
        .to_string();
    let p = ReminisceParams { query, limit, k };
    match server.run_reminisce(p, reader).await {
        Ok(reply) => present(
            StatusCode::OK,
            json,
            &report(
                reply,
                |r| serde_json::to_string(r).unwrap_or_default(),
                |r| {
                    let mut out = String::from("short_term (provisional/unfiled)\n");
                    match &r.short_term.error {
                        Some(error) => out.push_str(&format!("  error: {error}\n")),
                        None if r.short_term.items.is_empty() => out.push_str("  no match\n"),
                        None => {
                            for item in &r.short_term.items {
                                out.push_str(&format!(
                                    "  #{} [{}] pen={} provisional=true {}\n",
                                    item.id, item.status, item.pen, item.information
                                ));
                            }
                        }
                    }
                    out.push_str("long_term\n");
                    match &r.long_term.error {
                        Some(error) => out.push_str(&format!("  error: {error}\n")),
                        None if r.long_term.hits.is_empty() => out.push_str("  no match\n"),
                        None => {
                            for hit in &r.long_term.hits {
                                out.push_str(&format!("  {} via={}\n", hit.key, hit.via.name()));
                            }
                        }
                    }
                    out
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn semantic_search(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let mut fields = Vec::new();
    if let Some(raw) = params.maybe("fields") {
        for name in raw.split(',') {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            match Field::parse(name) {
                Some(f) => fields.push(f),
                None => {
                    return Err(ApiError::bad(json, format!("bad `fields`: {name}")));
                }
            }
        }
    }
    let deleted = match params.maybe("deleted") {
        Some(v) => match bool_param(v, "deleted") {
            Ok(b) => Some(b),
            Err(e) => return Err(ApiError::bad(json, e)),
        },
        None => None,
    };
    let p = SemanticSearchParams {
        query: params.maybe("q").map(ToString::to_string),
        doc_type: params.maybe("type").map(ToString::to_string),
        deleted,
        k: params.maybe("k").and_then(|v| v.parse().ok()),
        max_distance: params.maybe("max_distance").and_then(|v| v.parse().ok()),
        fields,
    };
    match server.run_semantic(p, reader).await {
        Ok(wire) => present(StatusCode::OK, json, &Table::new("hits", wire)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn garbage(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let args = match garbage_args(&params) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server
        .with_read("memory_garbage", reader, move |s| s.garbage(&args))
        .await
    {
        Ok(report) => {
            let wire = crate::wire::garbage::to_wire_json(&report)
                .map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("likely garbage", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

fn garbage_args(p: &Params) -> Result<crate::store::garbage::Args, String> {
    use crate::store::garbage::{
        Args, DEFAULT_AGE_MIN_DAYS, DEFAULT_AGE_POINTS_PER_DAY, DEFAULT_LIMIT, DEFAULT_MIN_SCORE,
    };
    Ok(Args {
        min_score: p.parse_as::<f64>("min_score")?.unwrap_or(DEFAULT_MIN_SCORE),
        age_min_days: p
            .parse_as::<i64>("age_min_days")?
            .unwrap_or(DEFAULT_AGE_MIN_DAYS),
        age_points_per_day: p
            .parse_as::<f64>("age_points_per_day")?
            .unwrap_or(DEFAULT_AGE_POINTS_PER_DAY),
        max_votes: p.parse_as::<i64>("max_votes")?.unwrap_or(0),
        max_in_links: p.parse_as::<i64>("max_in_links")?.unwrap_or(0),
        max_out_links: p.parse_as::<i64>("max_out_links")?,
        include_text_classes: p
            .maybe("include_text_classes")
            .map(|v| bool_param(v, "include_text_classes"))
            .transpose()?
            .unwrap_or(false),
        include_protected: p
            .maybe("include_protected")
            .map(|v| bool_param(v, "include_protected"))
            .transpose()?
            .unwrap_or(false),
        include_evidence: p
            .maybe("include_evidence")
            .map(|v| bool_param(v, "include_evidence"))
            .transpose()?
            .unwrap_or(true),
        limit: p.parse_as::<usize>("limit")?.unwrap_or(DEFAULT_LIMIT),
    })
}

pub async fn style_drift(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let limit = match params.parse_as::<usize>("limit") {
        Ok(v) => v.unwrap_or(store::style::DEFAULT_LIMIT),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server
        .with_read("memory_style", reader, move |s| s.style(limit))
        .await
    {
        Ok(report) => {
            let wire =
                crate::wire::style::to_wire_json(&report).map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("style drift", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn dupes(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let max_distance = match params.parse_as::<f32>("max_distance") {
        Ok(v) => v.unwrap_or(store::dupes::DEFAULT_MAX_DISTANCE),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let limit = match params.parse_as::<usize>("limit") {
        Ok(v) => v.unwrap_or(DUPES_LIMIT),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    if params.flag("plan") {
        return match server
            .with_read("memory_dupes", reader, move |s| {
                Ok((s.dupes_plan(max_distance, limit)?, s.scope_info()?))
            })
            .await
        {
            Ok((plan, scope)) => {
                let wire = crate::wire::dupes::plan_to_wire_json_scoped(&plan, Some(&scope))
                    .map_err(|e| ApiError::store(json, e))?;
                present(StatusCode::OK, json, &Table::new("merge plan", wire))
            }
            Err(e) => Err(ApiError::store(json, e)),
        };
    }
    match server
        .with_read("memory_dupes", reader, move |s| {
            Ok((s.dupes(max_distance, limit)?, s.scope_info()?))
        })
        .await
    {
        Ok((pairs, scope)) => {
            let wire = crate::wire::dupes::to_wire_json_scoped(&pairs, Some(&scope))
                .map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("dupes", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn triage(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let who = proven_pen(&caller, json)?;
    let pen = crate::names::Pen::new(&who).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    if doc.get("by").is_some() {
        return Err(ApiError::bad(
            json,
            "`by` is not accepted: the verdict carries the PROVEN pen from the connection",
        ));
    }
    let keys = match doc.get("keys").and_then(|v| v.as_array()) {
        Some(values) => {
            let mut keys = Vec::with_capacity(values.len());
            for value in values {
                let Some(key) = value.as_str() else {
                    return Err(ApiError::bad(json, "`keys` must contain two key strings"));
                };
                keys.push(
                    crate::names::Key::new(key).map_err(|e| ApiError::bad(json, e.to_string()))?,
                );
            }
            keys
        }
        None => {
            return Err(ApiError::bad(
                json,
                "`keys` must be an array of two memory keys",
            ));
        }
    };
    let verdict = match doc.get("verdict").and_then(|v| v.as_str()) {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "`verdict` is required")),
    };
    let note = doc.get("note").and_then(|v| v.as_str()).map(str::to_string);
    let cmd = crate::ops::Triage {
        keys,
        verdict,
        note,
    };
    match server
        .with_store("memory_triage", move |s| {
            crate::ops::memory_triage(s, &pen, cmd)
        })
        .await
    {
        Ok(out) => present(
            StatusCode::OK,
            json,
            &viewed(&out, |out| {
                format!(
                    "#{} {} / {} => {} (by {})\n",
                    out.id, out.keys[0], out.keys[1], out.verdict, out.asserted_by
                )
            }),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn triage_list(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let stale = match params.maybe("stale") {
        Some(v) => match bool_param(v, "stale") {
            Ok(v) => Some(v),
            Err(e) => return Err(ApiError::bad(json, e)),
        },
        None => None,
    };
    let limit = match params.parse_as::<usize>("limit") {
        Ok(v) => v.unwrap_or(store::triage::DEFAULT_LIMIT),
        Err(e) => return Err(ApiError::bad(json, e)),
    }
    .clamp(1, store::triage::MAX_LIMIT);
    let reader = reader_from(&caller);
    match server
        .with_read("memory_triage_list", reader, move |s| {
            s.triage_list(stale, limit)
        })
        .await
    {
        Ok(list) => present(
            StatusCode::OK,
            json,
            &report(
                list,
                |r| serde_json::to_string(r).unwrap_or_default(),
                |r| {
                    let mut out = format!("scope — {}\n", r.scope_info.statement);
                    for row in &r.rows {
                        out.push_str(&format!(
                            "#{} {} / {} => {} (by {}, stale={})\n",
                            row.id,
                            row.keys[0],
                            row.keys[1],
                            row.verdict,
                            row.asserted_by,
                            row.stale
                        ));
                    }
                    if r.rows.is_empty() {
                        out.push_str("no triage verdicts match\n");
                    }
                    out
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn tag_collisions(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let reader = reader_from(&caller);
    match server
        .with_read("memory_tag_collisions", reader, move |s| s.tag_collisions())
        .await
    {
        Ok(collisions) => present(
            StatusCode::OK,
            json,
            &report(
                collisions,
                |r| serde_json::to_string(r).unwrap_or_default(),
                |r| {
                    let mut out = format!("scope — {}\n", r.scope_info.statement);
                    for p in &r.pairs {
                        out.push_str(&format!(
                            "{} <-> {} ({}) counts {}:{}\n",
                            p.a, p.b, p.rule, p.a_count, p.b_count
                        ));
                    }
                    for d in &r.double_tagged {
                        out.push_str(&format!(
                            "double-tagged: {} / {} on {}\n",
                            d.tags[0],
                            d.tags[1],
                            d.keys.join(", ")
                        ));
                    }
                    if r.pairs.is_empty() && r.double_tagged.is_empty() {
                        out.push_str("no tag collisions\n");
                    }
                    out
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn tags_merge(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let who = proven_pen(&caller, json)?;
    let pen = crate::names::Pen::new(&who).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let field = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
    let (Some(from), Some(to)) = (field("from"), field("to")) else {
        return Err(ApiError::bad(json, "`from` and `to` are required"));
    };
    let dry_run = doc.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
    match server
        .with_store("memory_tags_merge", move |s| {
            crate::ops::memory_tags_merge(s, &pen, &from, &to, dry_run)
        })
        .await
    {
        Ok(out) => present(
            StatusCode::OK,
            json,
            &report(
                out,
                |r| serde_json::to_string(r).unwrap_or_default(),
                |r| {
                    format!(
                        "tag merge {} -> {} (dry_run={}): {} {}, {} refused\n",
                        r.from,
                        r.to,
                        r.dry_run,
                        r.changed.len(),
                        if r.dry_run { "would change" } else { "changed" },
                        r.refused.len()
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}
