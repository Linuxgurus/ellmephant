use super::*;

fn not_object(json: bool, what: &str) -> ApiError {
    ApiError::bad(json, format!("a JSON body is required for {what}"))
}

fn str_field<'a>(doc: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    doc.get(name).and_then(|v| v.as_str())
}

pub async fn record_append(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let actor = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(not_object(json, "record_append")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let source = match str_field(&doc, "source") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `source`")),
    };
    let summary = match str_field(&doc, "summary") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `summary`")),
    };
    let kind = str_field(&doc, "kind").unwrap_or("run").to_string();
    let level = str_field(&doc, "level").map(str::to_string);
    let status = str_field(&doc, "status").map(str::to_string);
    let detail = str_field(&doc, "detail").map(str::to_string);
    let payload = str_field(&doc, "payload").map(str::to_string);
    let subject = str_field(&doc, "subject").map(str::to_string);
    let trace = str_field(&doc, "trace").map(str::to_string);
    let dedupe = str_field(&doc, "dedupe").map(str::to_string);
    let promoted = str_field(&doc, "promoted").map(str::to_string);
    let keep_until = str_field(&doc, "keep_until").map(str::to_string);
    let out = server
        .with_store("record_append", move |s| {
            s.record_append(&store::record::NewRecord {
                source: &source,
                kind: &kind,
                level: level.as_deref(),
                status: status.as_deref(),
                summary: &summary,
                detail: detail.as_deref(),
                payload: payload.as_deref(),
                subject: subject.as_deref(),
                trace_id: trace.as_deref(),
                dedupe_key: dedupe.as_deref(),
                actor: Some(&actor),
                promoted_to: promoted.as_deref(),
                keep_until: keep_until.as_deref(),
            })
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |(id, written)| json_ok(serde_json::json!({ "id": id, "written": written })),
            |(id, written)| {
                if *written {
                    format!("recorded #{id}\n")
                } else {
                    format!("record #{id} already existed (dedupe); nothing written\n")
                }
            },
        ),
    )
}

pub async fn learn(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(not_object(json, "learn")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let params = match serde_json::from_value::<crate::mcp::LearnParams>(doc) {
        Ok(params) => params,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let subject_key = params.subject_key;
    let facts = params.facts;
    let tags = params.tags.unwrap_or_default();
    let affects = params.affects.unwrap_or_default();
    let expiration = params.expiration;
    let ids = server
        .with_store("learn", move |s| {
            s.learn(
                &subject_key,
                &facts,
                &tags,
                &affects,
                &pen,
                expiration.as_deref(),
            )
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            ids,
            |ids| json_ok(serde_json::json!({ "ids": ids, "status": "pending" })),
            |ids| {
                let list = ids
                    .iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("learned {list} (pending)\n")
            },
        ),
    )
}

pub async fn record_observe(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let actor = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(not_object(json, "record_observe")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let source = match str_field(&doc, "source") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `source`")),
    };
    let subject = match str_field(&doc, "subject") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `subject`")),
    };
    let value = match str_field(&doc, "value") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `value`")),
    };
    let detail = str_field(&doc, "detail").map(str::to_string);
    let keep_until = str_field(&doc, "keep_until").map(str::to_string);
    let dedupe = str_field(&doc, "dedupe").map(str::to_string);
    let out = server
        .with_store("record_observe", move |s| {
            s.record_observe(&store::record::Observation {
                source: &source,
                subject: &subject,
                value: &value,
                detail: detail.as_deref(),
                keep_until: keep_until.as_deref(),
                dedupe_key: dedupe.as_deref(),
                actor: Some(&actor),
            })
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |(id, written)| {
                json_ok(serde_json::json!({
                    "id": id,
                    "written": written,
                    "kind": "observation",
                }))
            },
            |(id, _)| format!("observed #{id}\n"),
        ),
    )
}

pub async fn record_close(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let actor = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(not_object(json, "record_close")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let trace = match str_field(&doc, "trace") {
        Some(v) => v.to_string(),
        None => return Err(ApiError::bad(json, "missing `trace`")),
    };
    let summary = str_field(&doc, "summary").unwrap_or("resolved").to_string();
    let trace_out = trace.clone();
    let id = server
        .with_store("record_close", move |s| {
            s.record_close(&trace, &summary, Some(&actor))
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            (id, trace_out),
            |(id, trace)| json_ok(serde_json::json!({ "id": id, "trace": trace })),
            |(id, trace)| format!("closed trace {trace} with record #{id}\n"),
        ),
    )
}

pub async fn record_list(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let limit = params.parse_as::<i64>("limit").ok().flatten().unwrap_or(50);
    let detail = params.flag("detail");
    let expired = params.flag("expired");
    let owned = OwnedFilter {
        source: params.maybe("source").map(str::to_string),
        kind: params.maybe("kind").map(str::to_string),
        subject: params.maybe("subject").map(str::to_string),
        trace: params.maybe("trace").map(str::to_string),
        status: params.maybe("status").map(str::to_string),
        since: params.maybe("since").map(str::to_string),
        until: params.maybe("until").map(str::to_string),
    };
    let rows = server
        .with_read("record_list", move |s| {
            let filter = store::record::Filter {
                source: owned.source.as_deref(),
                kind: owned.kind.as_deref(),
                subject: owned.subject.as_deref(),
                trace_id: owned.trace.as_deref(),
                status: owned.status.as_deref(),
                since: owned.since.as_deref(),
                until: owned.until.as_deref(),
                limit,
                include_detail: detail,
                include_expired: expired,
            };
            s.record_list(&filter)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    rows_response(json, rows)
}

struct OwnedFilter {
    source: Option<String>,
    kind: Option<String>,
    subject: Option<String>,
    trace: Option<String>,
    status: Option<String>,
    since: Option<String>,
    until: Option<String>,
}

fn rows_response(json: bool, rows: Vec<store::record::Record>) -> ApiResult<Response> {
    present(
        StatusCode::OK,
        json,
        &report(
            rows,
            |rows| serde_json::to_string(rows).unwrap_or_default(),
            |rows| {
                let mut out = String::new();
                for r in rows {
                    out.push_str(&format!(
                        "#{} {} {}/{} [{}] {}{}\n",
                        r.id,
                        r.at,
                        r.source,
                        r.kind,
                        r.level,
                        r.summary,
                        r.status
                            .as_deref()
                            .map(|s| format!(" ({s})"))
                            .unwrap_or_default()
                    ));
                }
                if rows.is_empty() {
                    out.push_str("no records match\n");
                }
                out
            },
        ),
    )
}

pub async fn record_search(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let query = params.maybe("query").unwrap_or("").to_string();
    let limit = params.parse_as::<i64>("limit").ok().flatten().unwrap_or(20);
    let detail = params.flag("detail");
    let expired = params.flag("expired");
    let rows = server
        .with_read("record_search", move |s| {
            s.record_search(&query, limit, detail, expired)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    rows_response(json, rows)
}

pub async fn record_latest(
    server: Server,
    _caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let source = params.maybe("source").map(str::to_string);
    let subject = params.maybe("subject").map(str::to_string);
    let limit = params.parse_as::<i64>("limit").ok().flatten().unwrap_or(50);
    let rows = server
        .with_read("record_latest", move |s| {
            s.record_latest(source.as_deref(), subject.as_deref(), limit)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    rows_response(json, rows)
}

pub async fn record_digest(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let _ = authorize(&state, &headers, json)?;
    let _ = proven_pen(&caller, json)?;
    let limit = params
        .parse_as::<i64>("limit")
        .ok()
        .flatten()
        .unwrap_or(200);
    let hold_secs = params
        .parse_as::<i64>("hold_secs")
        .ok()
        .flatten()
        .unwrap_or(store::record::DEFAULT_HOLD_SECS);
    let digest_report = server
        .with_store("record_digest", move |s| s.record_digest(limit, hold_secs))
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            digest_report,
            |r| serde_json::to_string(r).unwrap_or_default(),
            |r| {
                let mut out = format!(
                    "{} record(s) consumed; held {} on {} open trace(s), oldest {}\n",
                    r.consumed,
                    r.held_rows,
                    r.held_traces,
                    r.oldest_held.as_deref().unwrap_or("—")
                );
                for row in &r.rows {
                    out.push_str(&format!(
                        "#{} {}/{}/{} {}{}\n",
                        row.id,
                        row.source,
                        row.kind,
                        row.level,
                        row.summary,
                        row.trace_id
                            .as_deref()
                            .map(|t| format!(" [trace {t}]"))
                            .unwrap_or_default()
                    ));
                }
                out
            },
        ),
    )
}

pub async fn record_prune(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let _ = authorize(&state, &headers, json)?;
    let _ = proven_pen(&caller, json)?;
    let apply = params.flag("apply");
    let out = server
        .with_store("record_prune", move |s| s.record_prune(apply))
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            (apply, out),
            |t| {
                let (apply, (count, by)) = t;
                json_ok(serde_json::json!({
                    "apply": apply,
                    "count": count,
                    "by_source": by,
                }))
            },
            |t| {
                let (apply, (count, by)) = t;
                let verb = if *apply { "deleted" } else { "would delete" };
                format!("{verb} {count} record(s): {by:?}\n")
            },
        ),
    )
}
