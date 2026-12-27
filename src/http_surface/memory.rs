use super::*;

pub async fn memory_get(
    server: Server,
    _caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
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
            .with_read("memory_get", move |s| s.version(&lookup, n))
            .await
        {
            Ok(Some(past)) => present(
                StatusCode::OK,
                json,
                &MemoryCard {
                    mem: &past,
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
        .with_read("memory_get", move |s| s.show(&lookup))
        .await
    {
        Ok(mut mem) => {
            if !audit && let Some(seen) = server.bump_visit(&key) {
                mem.visits = seen;
            }
            present(
                StatusCode::OK,
                json,
                &MemoryCard {
                    mem: &mem,
                    version: None,
                },
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn backlinks(
    server: Server,
    _caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    match server
        .with_read("memory_backlinks", move |s| s.backlinks(&lookup))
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
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    match server.with_read("memory_dangling", |s| s.dangling()).await {
        Ok(audit) => {
            let wire = dangling_to_wire_json(&audit).map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("dangling", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn history(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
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
                .with_read("memory_history", move |s| s.versions(&lookup))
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
            .with_read("memory_history", move |s| s.version_index(orphans_only))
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
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let search = match search_params(&params) {
        Ok(p) => p,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server.run_search(search).await {
        Ok(wire) => present(StatusCode::OK, json, &Table::new("hits", wire)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn subject_search(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let query = params
        .maybe("query")
        .or_else(|| params.maybe("q"))
        .map(ToString::to_string);
    let prefix = params.maybe("prefix").map(ToString::to_string);
    let limit = match params.parse_as::<usize>("limit") {
        Ok(v) => v
            .unwrap_or(store::subject::SEARCH_DEFAULT_LIMIT)
            .clamp(1, store::subject::SEARCH_MAX_LIMIT),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server
        .with_read("subject_search", move |s| {
            s.subject_search(query.as_deref(), prefix.as_deref(), limit)
        })
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                rows,
                |rows| {
                    json_ok(serde_json::json!({
                        "subjects": rows,
                        "count": rows.len(),
                    }))
                },
                |rows| {
                    if rows.is_empty() {
                        "no subjects".to_string()
                    } else {
                        rows.iter()
                            .map(|r| {
                                format!("{}  id={}  memories={}\n", r.key, r.id, r.memory_count)
                            })
                            .collect::<Vec<_>>()
                            .join("")
                    }
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn subject_match(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let subject_id = match params.parse_as::<i64>("subject_id") {
        Ok(v) => v,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let k = match params.parse_as::<usize>("k") {
        Ok(v) => v,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let mut facts = params.all("facts");
    facts.extend(params.all("fact"));
    let req = store::subject::filing::Request {
        group_id: params.maybe("group_id").map(ToString::to_string),
        facts,
        subject_key: params.maybe("subject_key").map(ToString::to_string),
        subject_id,
        k,
    };
    match server
        .with_read("subject_match", move |s| s.subject_match(req))
        .await
    {
        Ok(matched) => present(
            StatusCode::OK,
            json,
            &report(
                matched,
                |matched| json_ok(serde_json::to_value(matched).unwrap_or_default()),
                |matched| {
                    let mut out = format!(
                        "subject match -> {} ({}) high_match={} threshold={:.3} margin={:.3}\n",
                        matched.chosen_key,
                        matched.basis,
                        matched.high_match,
                        matched.threshold,
                        matched.margin
                    );
                    for c in &matched.candidates {
                        out.push_str(&format!(
                            "  {}  id={}  distance={:.4}  memories={}\n",
                            c.key, c.id, c.distance, c.memory_count
                        ));
                    }
                    out
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn reminisce(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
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
    match server.run_reminisce(p).await {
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
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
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
        deleted,
        k: params.maybe("k").and_then(|v| v.parse().ok()),
        max_distance: params.maybe("max_distance").and_then(|v| v.parse().ok()),
        fields,
    };
    match server.run_semantic(p).await {
        Ok(wire) => present(StatusCode::OK, json, &Table::new("hits", wire)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn garbage(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let args = match garbage_args(&params) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    match server
        .with_read("memory_garbage", move |s| s.garbage(&args))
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

pub async fn dupes(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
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
            .with_read("memory_dupes", move |s| s.dupes_plan(max_distance, limit))
            .await
        {
            Ok(plan) => {
                let wire = crate::wire::dupes::plan_to_wire_json(&plan)
                    .map_err(|e| ApiError::store(json, e))?;
                present(StatusCode::OK, json, &Table::new("merge plan", wire))
            }
            Err(e) => Err(ApiError::store(json, e)),
        };
    }
    match server
        .with_read("memory_dupes", move |s| s.dupes(max_distance, limit))
        .await
    {
        Ok(pairs) => {
            let wire =
                crate::wire::dupes::to_wire_json(&pairs).map_err(|e| ApiError::store(json, e))?;
            present(StatusCode::OK, json, &Table::new("dupes", wire))
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn tag_collisions(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    match server
        .with_read("memory_tag_collisions", move |s| s.tag_collisions())
        .await
    {
        Ok(collisions) => present(
            StatusCode::OK,
            json,
            &report(
                collisions,
                |r| serde_json::to_string(r).unwrap_or_default(),
                |r| {
                    let mut out = String::new();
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
