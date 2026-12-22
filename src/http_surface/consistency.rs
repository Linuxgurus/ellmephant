use super::*;
use crate::store::links::Rel;

pub async fn recheck(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let scope = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => serde_json::Value::Object(serde_json::Map::new()),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let note = doc
        .get("note")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| params.maybe("note").map(ToString::to_string));
    let next = doc
        .get("recheck_by")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| params.maybe("recheck_by").map(ToString::to_string));
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    match server
        .with_store("memory_recheck", move |s| {
            s.recheck(&lookup, &pen, note.as_deref(), next.as_deref())
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, key = %out.key, version = out.version, "recheck recorded over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    out,
                    |out| json_ok(serde_json::to_value(out).unwrap_or_default()),
                    |out| {
                        format!(
                            "rechecked {} (version {}, note: {})",
                            out.key, out.version, out.note
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn diff(
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let n = match params.parse_as::<usize>("n") {
        Ok(v) => v.unwrap_or(5).clamp(1, 50),
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    let reader = reader_from(&caller);
    match server
        .with_read("memory_diff", reader, move |s| {
            s.state_vs_record(&lookup, n)
        })
        .await
    {
        Ok(view) => present(
            StatusCode::OK,
            json,
            &report(
                view,
                |view| json_ok(serde_json::to_value(view).unwrap_or_default()),
                |view| {
                    format!(
                        "{} — current v{} beside {} version(s)",
                        view.key,
                        view.current.version,
                        view.versions.len()
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn edge(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required for /edge")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let p: crate::mcp::EdgeParams = serde_json::from_value(doc)
        .map_err(|e| ApiError::bad(json, format!("bad edge body: {e}")))?;
    let rel = Rel::parse(&p.rel).ok_or_else(|| {
        ApiError::bad(
            json,
            format!(
                "unknown rel `{}`: use see | supersedes | part-of | contradicts",
                p.rel
            ),
        )
    })?;
    let from = crate::names::Key::new(&p.from).map_err(|e| ApiError::store(json, e))?;
    let to = p.to.clone();
    if p.remove.unwrap_or(false) {
        let log_from = from.to_string();
        match server
            .with_store("memory_edge", move |s| s.remove_edge(&from, &to, rel, &pen))
            .await
        {
            Ok(removed) => {
                tracing::info!(area = scope.area, from = %log_from, rel = rel.as_str(), removed, "edge removed over http");
                present(
                    StatusCode::OK,
                    json,
                    &report(
                        (log_from, p.to, rel, removed),
                        |(from, to, rel, removed)| {
                            json_ok(serde_json::json!({
                                "status": if *removed { "removed" } else { "absent" },
                                "from": from,
                                "to": to,
                                "rel": rel.as_str(),
                                "removed": removed,
                            }))
                        },
                        |(from, to, rel, removed)| {
                            format!(
                                "{} {} {} -> {}",
                                if *removed { "removed" } else { "absent" },
                                rel.as_str(),
                                from,
                                to
                            )
                        },
                    ),
                )
            }
            Err(e) => Err(ApiError::store(json, e)),
        }
    } else {
        match server
            .with_store("memory_edge", move |s| s.assert_edge(&from, &to, rel, &pen))
            .await
        {
            Ok(out) => {
                tracing::info!(area = scope.area, from = %out.from, to = %out.to, rel = out.rel.as_str(), "edge asserted over http");
                present(
                    StatusCode::OK,
                    json,
                    &report(
                        out,
                        |out| {
                            json_ok(serde_json::json!({
                                "status": "asserted",
                                "edge": out,
                            }))
                        },
                        |out| {
                            format!(
                                "asserted {} {} -> {} by {}",
                                out.rel.as_str(),
                                out.from,
                                out.to,
                                out.asserted_by
                            )
                        },
                    ),
                )
            }
            Err(e) => Err(ApiError::store(json, e)),
        }
    }
}

pub async fn edges(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let rel = match params.maybe("rel") {
        Some(raw) => Some(Rel::parse(raw).ok_or_else(|| {
            ApiError::bad(
                json,
                format!("unknown rel `{raw}`: use see | supersedes | part-of | contradicts"),
            )
        })?),
        None => None,
    };
    let key = params.maybe("key").map(ToString::to_string);
    let reader = reader_from(&caller);
    match server
        .with_read("memory_edges", reader, move |s| {
            s.edges(key.as_deref(), rel)
        })
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                rows,
                |rows| json_ok(serde_json::json!({ "edges": rows })),
                |rows| format!("{} edge(s)", rows.len()),
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn due(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let reader = reader_from(&caller);
    match server
        .with_read("memory_recheck_due", reader, |s| s.due())
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                rows,
                |rows| json_ok(serde_json::json!({ "due": rows })),
                |rows| format!("{} due", rows.len()),
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn contradictions(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let reader = reader_from(&caller);
    match server
        .with_read("memory_contradictions", reader, |s| s.queue())
        .await
    {
        Ok(queue) => present(
            StatusCode::OK,
            json,
            &report(
                queue,
                |queue| json_ok(serde_json::to_value(queue).unwrap_or_default()),
                |queue| {
                    format!(
                        "{} pair(s), {} due; signals {:?}",
                        queue.pairs.len(),
                        queue.due.len(),
                        queue.signals
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}
