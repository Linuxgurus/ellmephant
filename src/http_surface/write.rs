use super::*;

pub async fn upsert(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let wait = matches!(params.get("wait"), Some("true") | Some("1"));
    let scope = authorize(&state, &headers, json)?;
    let bytes = body_bytes(body).await.map_err(|e| ApiError::bad(json, e))?;
    let (patch, as_pen) = parse_patch(&headers, &bytes).map_err(|e| ApiError::bad(json, e))?;
    let caller = caller
        .pen()
        .map_err(|r| refusal_response(json, r, StatusCode::UNAUTHORIZED))?
        .clone();
    let credit = as_pen
        .as_deref()
        .map(crate::names::Pen::new)
        .transpose()
        .map_err(|e| ApiError::bad(json, e))?;
    let cmd = crate::ops::Upsert { patch, credit };
    match server
        .with_store("memory_upsert", move |s| {
            crate::ops::memory_upsert(s, &caller, cmd)
        })
        .await
    {
        Ok(out) => match out.conflict {
            Some(current) => conflict_response(json, scope, out.key.to_string(), current),
            None => stored_response(server, json, scope, wait, out).await,
        },
        Err(e) => Err(ApiError::store(json, e)),
    }
}

fn parse_patch(
    headers: &HeaderMap,
    bytes: &[u8],
) -> Result<(store::Patch, Option<String>), String> {
    if is_json_content(headers) {
        memory_patch_json(bytes)
    } else {
        memory_patch_text(&String::from_utf8_lossy(bytes))
    }
}

fn conflict_response(json: bool, scope: Scope, key: String, current: i64) -> ApiResult<Response> {
    tracing::info!(
        area = scope.area,
        key = %key,
        version = current,
        "compare-and-swap write refused over http"
    );
    present(
        StatusCode::CONFLICT,
        json,
        &report(
            (key, current),
            |(key, current)| {
                json_ok(serde_json::json!({
                    "status": "conflict",
                    "key": key,
                    "current_version": current,
                }))
            },
            |(key, current)| format!("conflict: {key} is at version {current}; nothing written"),
        ),
    )
}

async fn stored_response(
    server: Server,
    json: bool,
    scope: Scope,
    wait: bool,
    out: store::MergeOutcome,
) -> ApiResult<Response> {
    let key = out.key.clone();
    let mut result = serde_json::json!({
        "status": if out.created { "created" } else { "updated" },
        "key": key.clone(),
        "queued": out.queued,
        "body_chars": out.body_chars,
        "links": out.links,
    });
    if let Some(id) = out.from_record {
        result["from_record"] = serde_json::json!(id);
    }
    let mut indexed: Option<bool> = None;
    if wait {
        indexed = Some(match server.encode_now(&out.key).await {
            Ok(indexed) => indexed,
            Err(err) => {
                tracing::warn!(key = %out.key, error = %err, "?wait=true could not index");
                result["encode_error"] = serde_json::json!(err.to_string());
                false
            }
        });
        result["indexed"] = serde_json::json!(indexed);
    }
    tracing::info!(area = scope.area, key = %key, "memory stored over http");
    present(
        StatusCode::OK,
        json,
        &report(
            (result, key, out.queued, indexed),
            |(result, _, _, _)| json_ok(result.clone()),
            |(_, key, queued, indexed)| match indexed {
                Some(indexed) => format!("stored {key} (queued={queued}, indexed={indexed})"),
                None => format!("stored {key} (queued={queued})"),
            },
        ),
    )
}

pub async fn memory_delete(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    match server
        .with_store("memory_delete", move |s| {
            crate::ops::memory_delete(s, &pen, &lookup)
        })
        .await
    {
        Ok(Some(remaining)) => {
            tracing::info!(area = scope.area, key = %key, versions = remaining, "memory removed over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (key, remaining),
                    |(key, remaining)| {
                        json_ok(serde_json::json!({
                            "status": "removed",
                            "key": key,
                            "versions_remaining": remaining,
                        }))
                    },
                    |(key, remaining)| {
                        format!(
                            "deleted {key} ({remaining} version(s) remain, the newest being the state it had)"
                        )
                    },
                ),
            )
        }
        Ok(None) => Err(ApiError::not_found(json, format!("no such memory: {key}"))),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn history_search(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let Some(phrase) = params.get("q").map(ToString::to_string) else {
        return Err(ApiError::new(
            true,
            StatusCode::BAD_REQUEST,
            "need `q` (words to find)",
        ));
    };
    let limit = params
        .get("k")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 200);
    let kind = match params.get("type").map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => crate::store::links::Kind::parse(raw)
            .ok_or_else(|| ApiError::bad(true, format!("unknown document type `{raw}`")))?,
        None => crate::store::links::Kind::Memory,
    };
    let scope = authorize(&state, &headers, true)?;
    proven_pen(&caller, true)?;
    let reader = reader_from(&caller);
    match server
        .with_read("memory_history_search", reader, move |s| {
            Ok((s.history_search_of(kind, &phrase, limit)?, s.scope_info()?))
        })
        .await
    {
        Ok((hits, scope_info)) => {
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
            tracing::info!(
                area = scope.area,
                hits = rows.len(),
                "history searched over http"
            );
            present(
                StatusCode::OK,
                true,
                &report(
                    (rows, scope_info),
                    |(rows, scope_info)| {
                        json_ok(serde_json::json!({
                            "scope_info": scope_info,
                            "hits": rows,
                        }))
                    },
                    |(rows, scope_info)| {
                        format!(
                            "scope — {}\n{} past state(s) matched",
                            scope_info.statement,
                            rows.len()
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(true, e)),
    }
}

pub async fn history_erase(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let ask_key = params.get("key").map(ToString::to_string);
    let ask_orphans = matches!(params.get("orphans"), Some("true") | Some("1"));
    let ask_keep = params
        .parse_as::<usize>("keep")
        .map_err(|e| ApiError::bad(true, e))?;
    let ask_confirm = matches!(params.get("confirm"), Some("true") | Some("1"));
    let doc_type = match params.get("type").map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            crate::store::links::Kind::parse(raw)
                .ok_or_else(|| ApiError::bad(true, format!("unknown document type `{raw}`")))?,
        ),
        None => None,
    };
    let json = true;
    let scope = authorize(&state, &headers, json)?;
    if !ask_confirm {
        return Err(ApiError::bad(
            json,
            "this destroys text and nothing can restore it: pass confirm=true",
        ));
    }
    let pen = proven_pen(&caller, json)?;
    match (ask_key, ask_orphans, ask_keep) {
        (Some(key), false, None) => {
            let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
            let kind = doc_type;
            match server
                .with_store("memory_history_erase", move |s| match kind {
                    Some(kind) => s.erase_history_of(kind, &lookup),
                    None => s.erase_history_any(&lookup),
                })
                .await
            {
                Ok(n) => {
                    tracing::info!(area = scope.area, key = %key, versions = n, "history erased over http");
                    present(
                        StatusCode::OK,
                        json,
                        &report(
                            (key, n),
                            |(key, n)| {
                                json_ok(serde_json::json!({
                                    "status": "erased",
                                    "key": key,
                                    "versions_erased": n,
                                }))
                            },
                            |(key, n)| format!("erased {n} version(s) of {key}"),
                        ),
                    )
                }
                Err(e) => Err(ApiError::store(json, e)),
            }
        }
        (None, true, None) => match server
            .with_store("memory_history_erase", move |s| match doc_type {
                Some(kind) => s.erase_orphan_history_of(kind),
                None => s.erase_orphan_history(),
            })
            .await
        {
            Ok((keys, versions)) => {
                tracing::info!(
                    area = scope.area,
                    keys,
                    versions,
                    "orphan history erased over http"
                );
                present(
                    StatusCode::OK,
                    json,
                    &report(
                        (keys, versions),
                        |(keys, versions)| {
                            json_ok(serde_json::json!({
                                "status": "erased",
                                "orphan_keys": keys,
                                "versions_erased": versions,
                            }))
                        },
                        |(keys, versions)| {
                            format!("erased {versions} version(s) of {keys} deleted key(s)")
                        },
                    ),
                )
            }
            Err(e) => Err(ApiError::store(json, e)),
        },
        (None, false, Some(keep)) => {
            let actor = pen.clone();
            match server
                .with_store("memory_history_erase", move |s| {
                    s.erase_older_history(keep, &actor)
                })
                .await
            {
                Ok(out) => {
                    let keys = out.keys_pruned;
                    let versions = out.versions_erased;
                    tracing::info!(
                        area = scope.area,
                        keep,
                        keys,
                        versions,
                        refused = out.refused.len(),
                        "old history erased over http"
                    );
                    present(
                        StatusCode::OK,
                        json,
                        &report(
                            out,
                            |out: &store::version::Retention| {
                                json_ok(serde_json::to_value(out).unwrap_or_default())
                            },
                            |out: &store::version::Retention| {
                                format!(
                                    "kept newest {} version(s) per key; erased {} version(s) across {} key(s); {} refused",
                                    out.keep,
                                    out.versions_erased,
                                    out.keys_pruned,
                                    out.refused.len()
                                )
                            },
                        ),
                    )
                }
                Err(e) => Err(ApiError::store(json, e)),
            }
        }
        _ => Err(ApiError::bad(
            json,
            "pass exactly one of key=<slug>, orphans=true, or keep=<n>",
        )),
    }
}

pub async fn upvote(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    proven_pen(&caller, json)?;
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let keys = match body.as_ref().and_then(|b| b.get("keys")) {
        Some(value) => match serde_json::from_value::<crate::mcp::OneOrMany>(value.clone()) {
            Ok(parsed) => parsed.into_vec(),
            Err(_) => {
                return Err(ApiError::bad(
                    json,
                    format!("bad `keys`: {value} (a string or an array of strings expected)"),
                ));
            }
        },
        None => vec![key.clone()],
    };
    let named = keys.join(", ");
    let keys = keys
        .into_iter()
        .map(|k| crate::names::Key::new(&k))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ApiError::bad(json, e.to_string()))?;
    match crate::mcp::upvote_sweep(&server, reader_from(&caller), keys).await {
        Ok(payload) => {
            tracing::info!(area = scope.area, keys = %named, "upvoted over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (payload, named),
                    |(payload, _)| payload.clone(),
                    |(_, named)| format!("upvoted {named}"),
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn append(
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
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let line = match body
        .as_ref()
        .and_then(|b| b.get("line"))
        .and_then(|l| l.as_str())
    {
        Some(line) => line.to_string(),
        None => match params.maybe("line") {
            Some(line) => line.to_string(),
            None => {
                return Err(ApiError::bad(
                    json,
                    "missing `line`: send a JSON body {\"line\": \"...\"}, or `?line=...`",
                ));
            }
        },
    };
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let force = params.flag("force");
    let target = crate::names::Key::slug(&key);
    match server
        .with_store("memory_append", move |s| {
            crate::ops::memory_append(s, &pen, &target, &line, force)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, key = %key, appended = out.appended, "appended over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (out, key),
                    |(out, _)| serde_json::to_string(out).unwrap_or_default(),
                    |(out, key)| {
                        if out.appended {
                            format!("appended one line to {key}")
                        } else {
                            format!("{key} already carries that line — nothing written")
                        }
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn merge(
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
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    if let Some(given) = body
        .as_ref()
        .and_then(|b| b.get("from"))
        .and_then(|f| f.as_str())
        && given != key
    {
        return Err(ApiError::bad(
            json,
            format!("body `from` is `{given}` but the path names `{key}`"),
        ));
    }
    let into = match body
        .as_ref()
        .and_then(|b| b.get("into"))
        .and_then(|i| i.as_str())
    {
        Some(into) => into.to_string(),
        None => match params.maybe("into") {
            Some(into) => into.to_string(),
            None => {
                return Err(ApiError::bad(
                    json,
                    "missing `into`: send `?into=<key>`, or a JSON body {\"into\": \"<key>\"}",
                ));
            }
        },
    };
    let from = crate::names::Key::slug(&key);
    let target = crate::names::Key::slug(&into);
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    match server
        .with_store("memory_merge", move |s| {
            crate::ops::memory_merge(s, &pen, &from, &target)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, from = %key, into = %into, "merged over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (out, key, into),
                    |(out, _, _)| serde_json::to_string(out).unwrap_or_default(),
                    |(out, key, into)| {
                        format!(
                            "merged {key} -> {into} ({} line(s) integrated, {} refs repointed)",
                            out.integrated.len(),
                            out.bodies
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn fold(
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
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    if let Some(given) = body
        .as_ref()
        .and_then(|b| b.get("from"))
        .and_then(|f| f.as_str())
        && given != key
    {
        return Err(ApiError::bad(
            json,
            format!("body `from` is `{given}` but the path names `{key}`"),
        ));
    }
    let into = match body
        .as_ref()
        .and_then(|b| b.get("into"))
        .and_then(|i| i.as_str())
    {
        Some(into) => into.to_string(),
        None => match params.maybe("into") {
            Some(into) => into.to_string(),
            None => {
                return Err(ApiError::bad(
                    json,
                    "missing `into`: send `?into=<key>`, or a JSON body {\"into\": \"<key>\"}",
                ));
            }
        },
    };
    let from = crate::names::Key::slug(&key);
    let target = crate::names::Key::slug(&into);
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    match server
        .with_store("memory_fold", move |s| {
            crate::ops::memory_fold(s, &pen, &from, &target)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, from = %key, into = %into, changed = out.changed, "folded over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (out, key, into),
                    |(out, _, _)| serde_json::to_string(out).unwrap_or_default(),
                    |(out, key, into)| {
                        format!(
                            "folded {key} into {into} ({} line(s) appended{})",
                            out.integrated.len(),
                            if out.changed {
                                ""
                            } else {
                                "; nothing was missing"
                            }
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn split(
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
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => {
            return Err(ApiError::bad(
                json,
                "a JSON body is required for memory_split",
            ));
        }
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let Ok(mut doc) = serde_json::from_value::<serde_json::Map<String, serde_json::Value>>(doc)
    else {
        return Err(ApiError::bad(
            json,
            "memory_split body must be a JSON object",
        ));
    };
    let path_key = crate::names::Key::slug(&key);
    if let Some(given) = doc
        .get("key")
        .or_else(|| doc.get("source"))
        .and_then(|v| v.as_str())
        && crate::names::Key::slug(given) != path_key
    {
        return Err(ApiError::bad(
            json,
            format!("body names `{given}` but the path names `{key}`"),
        ));
    }
    doc.remove("source");
    doc.entry("key".to_string())
        .or_insert_with(|| serde_json::Value::String(path_key.to_string()));
    let p: crate::mcp::SplitParams = serde_json::from_value(serde_json::Value::Object(doc))
        .map_err(|e| ApiError::bad(json, format!("bad split body: {e}")))?;
    let source = crate::names::Key::new(&p.key).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let parts = p
        .parts
        .into_iter()
        .map(|part| {
            let key = crate::names::Key::new(&part.key)
                .map_err(|e| ApiError::bad(json, e.to_string()))?;
            Ok(store::rewrite::SplitPart {
                key,
                title: part.title,
                body: part.body,
                tags: part.tags,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let out = server
        .with_store("memory_split", move |s| {
            crate::ops::memory_split(s, &pen, &source, parts)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    tracing::info!(area = scope.area, key = %key, parts = out.parts.len(), "split over http");
    present(
        StatusCode::OK,
        json,
        &report(
            (out, key),
            |(out, _)| serde_json::to_string(out).unwrap_or_default(),
            |(out, key)| {
                format!(
                    "split {key} into {} part(s); before {} chars, after {} chars",
                    out.parts.len(),
                    out.before_chars,
                    out.after_chars
                )
            },
        ),
    )
}

pub async fn rebalance(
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
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => serde_json::Value::Object(serde_json::Map::new()),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let Ok(mut doc) = serde_json::from_value::<serde_json::Map<String, serde_json::Value>>(doc)
    else {
        return Err(ApiError::bad(
            json,
            "memory_rebalance body must be a JSON object",
        ));
    };
    let path_from = crate::names::Key::slug(&key);
    if let Some(given) = doc
        .get("from")
        .or_else(|| doc.get("key"))
        .and_then(|v| v.as_str())
        && crate::names::Key::slug(given) != path_from
    {
        return Err(ApiError::bad(
            json,
            format!("body `from` is `{given}` but the path names `{key}`"),
        ));
    }
    doc.remove("key");
    doc.entry("from".to_string())
        .or_insert_with(|| serde_json::Value::String(path_from.to_string()));
    if !doc
        .get("to")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
        && let Some(to) = params.maybe("to")
    {
        doc.insert("to".to_string(), serde_json::Value::String(to.to_string()));
    }
    if !doc
        .get("fact")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
        && let Some(fact) = params.maybe("fact")
    {
        doc.insert(
            "fact".to_string(),
            serde_json::Value::String(fact.to_string()),
        );
    }
    let p: crate::mcp::RebalanceParams = serde_json::from_value(serde_json::Value::Object(doc))
        .map_err(|e| ApiError::bad(json, format!("bad rebalance body: {e}")))?;
    let from = crate::names::Key::new(&p.from).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let to = crate::names::Key::new(&p.to).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let out = server
        .with_store("memory_rebalance", move |s| {
            crate::ops::memory_rebalance(s, &pen, &from, &to, &p.fact)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    tracing::info!(area = scope.area, from = %out.from, to = %out.to, "rebalanced over http");
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| serde_json::to_string(out).unwrap_or_default(),
            |out| {
                format!(
                    "rebalanced {} -> {}: from {} to {} chars, destination {} to {} chars",
                    out.from,
                    out.to,
                    out.from_chars_before,
                    out.from_chars_after,
                    out.to_chars_before,
                    out.to_chars_after
                )
            },
        ),
    )
}

pub async fn adopt(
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
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let force = body
        .as_ref()
        .and_then(|b| b.get("force"))
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| matches!(params.get("force"), Some("true") | Some("1")));
    let pen = match caller.pen_or("adopt needs a proven identity (X-Stet-From + X-Stet-Auth)") {
        Ok(pen) => pen.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let adopting = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    let actor = pen.clone();
    match server
        .with_store("memory_adopt", move |s| {
            crate::ops::memory_adopt(s, &actor, &adopting, None, force)
        })
        .await
    {
        Ok(()) => {
            tracing::info!(area = scope.area, key = %key, owner = %pen, "adopted over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (key, pen),
                    |(key, pen)| {
                        serde_json::json!({
                            "status": "adopted",
                            "key": key,
                            "owner": pen.as_str(),
                        })
                        .to_string()
                    },
                    |(key, pen)| format!("adopted {key} as {pen}"),
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn reparse(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = proven_pen(&caller, json)?;
    match server
        .with_store("memory_reparse", move |s| s.reparse())
        .await
    {
        Ok(report) => {
            tracing::info!(
                area = scope.area,
                pen = %caller,
                rows = report.rows,
                edges = report.edges,
                "re-parsed the link graph over http"
            );
            present(
                StatusCode::OK,
                json,
                &super::report(
                    report,
                    |report| {
                        json_ok(serde_json::json!({
                            "status": "reparsed",
                            "rows": report.rows,
                            "edges": report.edges,
                        }))
                    },
                    |report| {
                        format!(
                            "re-parsed {} document(s); the graph now holds {} edge(s)",
                            report.rows, report.edges
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn reembed(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = proven_pen(&caller, json)?;
    match server
        .with_store("memory_reembed", move |s| s.reembed())
        .await
    {
        Ok(report) => {
            tracing::info!(
                area = scope.area,
                pen = %caller,
                queued = report.queued,
                "queued a re-embed over http"
            );
            present(
                StatusCode::OK,
                json,
                &super::report(
                    report,
                    |report| {
                        json_ok(serde_json::json!({
                                        "status": "queued",
                                        "queued": report.queued,
                                        "projects": report.projects,
                        "projects_queued": report.projects,
                                        "dim": report.dim,
                                        "rebuilt": report.rebuilt,
                                        "model": report.model,
                                    }))
                    },
                    |report| {
                        format!(
                            "queued {} document(s) for re-embedding ({} rebuilt)",
                            report.queued, report.rebuilt
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn project_upsert(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let patch = if is_json_content(&headers) {
        project_patch_json(&bytes)
    } else {
        project_patch_text(&String::from_utf8_lossy(&bytes))
    };
    let patch = match patch {
        Ok(p) => p,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let proven = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    match server
        .with_store("project_upsert", move |s| {
            crate::ops::project_upsert(s, &proven, &patch)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, key = %out.key, "project stored over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    out,
                    |out| {
                        json_ok(serde_json::json!({
                            "status": if out.created { "created" } else { "updated" },
                            "key": out.key,
                        }))
                    },
                    |out| {
                        format!(
                            "stored project {} ({})",
                            out.key,
                            if out.created { "created" } else { "updated" }
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn project_delete(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let shown = project::normalize_key(&key);
    match server
        .with_store("project_delete", move |s| {
            crate::ops::project_delete(s, &pen, &key)
        })
        .await
    {
        Ok(true) => {
            tracing::info!(area = scope.area, key = %shown, "project removed over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    shown,
                    |key| {
                        json_ok(serde_json::json!({
                            "status": "removed",
                            "key": key,
                        }))
                    },
                    |key| format!("removed project {key}"),
                ),
            )
        }
        Ok(false) => Err(ApiError::store(json, crate::error::Error::NoProject(shown))),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn rename(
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
    let body = match json_body(&headers, body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    if let Some(given) = body
        .as_ref()
        .and_then(|b| b.get("key"))
        .and_then(|k| k.as_str())
        && given != key
    {
        return Err(ApiError::bad(
            json,
            format!("body `key` is `{given}` but the path names `{key}`"),
        ));
    }
    let new_key = match body
        .as_ref()
        .and_then(|b| b.get("new_key"))
        .and_then(|v| v.as_str())
    {
        Some(v) => v.to_string(),
        None => match params.maybe("new_key") {
            Some(v) => v.to_string(),
            None => {
                return Err(ApiError::bad(
                    json,
                    "missing `new_key`: send `?new_key=<key>`, or a JSON body {\"new_key\": \"<key>\"}",
                ));
            }
        },
    };
    let pen = match caller.pen() {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let old = crate::names::Key::slug(&key);
    let new_key = crate::names::Key::slug(&new_key);
    match server
        .with_store("memory_rename", move |s| {
            crate::ops::memory_rename(s, &pen, &old, &new_key)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(
                area = scope.area,
                key = %key,
                new_key = %out.key,
                bodies = out.bodies,
                projects = out.projects,
                edges = out.edges,
                "memory renamed over http"
            );
            present(
                StatusCode::OK,
                json,
                &report(
                    (out, key),
                    |(out, _)| serde_json::to_string(out).unwrap_or_default(),
                    |(out, old)| {
                        format!(
                            "renamed {old} -> {} ({} body/bodies and {} project state(s) rewritten, {} edge(s) repointed, {} preload(s), {} version(s) retained under the old key)",
                            out.key,
                            out.bodies,
                            out.projects,
                            out.edges,
                            out.preloads,
                            out.versions_retained
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn forget(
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
        Ok(None) => {
            return Err(ApiError::bad(json, "a JSON body is required for forget"));
        }
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let params = match serde_json::from_value::<crate::mcp::ForgetParams>(doc) {
        Ok(params) => params,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let information = params.information;
    let key = server
        .with_store("forget", move |s| {
            crate::ops::memory_forget(s, &pen, &information)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            key,
            |key| {
                json_ok(serde_json::json!({
                    "status": "removed",
                    "key": key,
                }))
            },
            |key| format!("forget removed {key}\n"),
        ),
    )
}
