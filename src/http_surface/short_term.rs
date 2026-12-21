use super::*;

pub async fn short_term_claim(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let _ = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let item = server
        .with_store("short_term_claim", move |s| s.short_term_claim(&pen))
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            item,
            |item| json_ok(serde_json::json!({ "item": item })),
            |item| match item {
                Some(item) => format!(
                    "claimed #{} ({}): {}\n",
                    item.id, item.pen, item.information
                ),
                None => "no pending short-term item\n".to_string(),
            },
        ),
    )
}

pub async fn short_term_group_pull(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let _ = authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let limit = params
        .parse_as::<usize>("limit")
        .map_err(|msg| ApiError::bad(json, msg))?
        .unwrap_or(store::consolidator::DEFAULT_GROUP_LIMIT)
        .clamp(1, store::consolidator::MAX_GROUP_LIMIT);
    let out = server
        .with_store("short_term_group_pull", move |s| {
            s.short_term_group_pull(&pen, limit)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| json_ok(serde_json::to_value(out).unwrap_or_default()),
            |out| {
                let label = out.group_id.as_deref().unwrap_or("(empty)");
                let mut text = format!("short-term group {label} — {} item(s)\n", out.items.len());
                for item in &out.items {
                    let via = item.via.as_deref().unwrap_or("seed");
                    text.push_str(&format!(
                        "  #{} [{}] {}  {}\n",
                        item.id, via, item.pen, item.information
                    ));
                }
                if let Some(err) = &out.lexical_error {
                    text.push_str(&format!("  lexical_error: {err}\n"));
                }
                if let Some(err) = &out.semantic_error {
                    text.push_str(&format!("  semantic_error: {err}\n"));
                }
                text
            },
        ),
    )
}

pub async fn short_term_group(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let group_id = match params.maybe("group_id") {
        Some(id) => id.to_string(),
        None => return Err(ApiError::bad(json, "`group_id` is required")),
    };
    let reader = reader_from(&caller);
    let lookup = group_id.clone();
    let items = server
        .with_read("short_term_group", reader, move |s| {
            s.short_term_group(&lookup)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    let out = (group_id, items);
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |(group_id, items)| {
                json_ok(serde_json::json!({
                    "group_id": group_id,
                    "count": items.len(),
                    "items": items,
                }))
            },
            |(group_id, items)| {
                let mut text = format!("short-term group {group_id} — {} row(s)\n", items.len());
                for item in items {
                    text.push_str(&format!(
                        "  #{} [{}] {}  {}\n",
                        item.id, item.status, item.pen, item.information
                    ));
                }
                text
            },
        ),
    )
}

pub async fn short_term_neighbours(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let id = match params.parse_as::<i64>("id") {
        Ok(Some(id)) => id,
        Ok(None) => return Err(ApiError::bad(json, "`id` is required")),
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let limit = params
        .parse_as::<usize>("limit")
        .map_err(|msg| ApiError::bad(json, msg))?
        .unwrap_or(store::consolidator::DEFAULT_NEIGHBOURS)
        .clamp(1, store::consolidator::MAX_NEIGHBOURS);
    let reader = reader_from(&caller);
    let out = server
        .with_read("short_term_neighbours", reader, move |s| {
            s.short_term_neighbours(id, limit)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| serde_json::to_string(out).unwrap_or_default(),
            |out| {
                let mut text = format!("short-term #{}: {}\n", out.item.id, out.item.information);
                for n in &out.neighbours {
                    text.push_str(&format!(
                        "  {}  {}  [{}]  {}\n",
                        n.key, n.title, n.via, n.snippet
                    ));
                }
                if out.neighbours.is_empty() {
                    text.push_str("  (no long-term neighbours)\n");
                }
                text
            },
        ),
    )
}

pub async fn short_term_receipt(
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
            return Err(ApiError::bad(
                json,
                "a JSON body is required for short_term_receipt",
            ));
        }
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let id = doc
        .get("id")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| ApiError::bad(json, "missing integer `id`"))?;
    let outcome = doc
        .get("outcome")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad(json, "missing `outcome`"))?
        .to_string();
    let field = |name: &str| doc.get(name).and_then(|v| v.as_str()).map(str::to_string);
    let filed_key = field("filed_key");
    let reason = field("reason");
    let receipt = field("receipt");
    let out = server
        .with_store("short_term_receipt", move |s| {
            s.short_term_receipt(
                &pen,
                &store::consolidator::ReceiptInput {
                    id,
                    outcome: &outcome,
                    filed_key: filed_key.as_deref(),
                    reason: reason.as_deref(),
                    receipt: receipt.as_deref(),
                },
            )
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| serde_json::to_string(out).unwrap_or_default(),
            |out| format!("short-term #{} {}\n", out.item_id, out.status),
        ),
    )
}

pub async fn short_term_list(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let status = params.maybe("status").map(str::to_string);
    let limit = params
        .parse_as::<usize>("limit")
        .map_err(|msg| ApiError::bad(json, msg))?
        .unwrap_or(store::consolidator::DEFAULT_LIST_LIMIT)
        .clamp(1, store::consolidator::MAX_LIST_LIMIT);
    let reader = reader_from(&caller);
    let items = server
        .with_read("short_term_list", reader, move |s| {
            s.short_term_list(status.as_deref(), limit)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            items,
            |items| {
                json_ok(serde_json::json!({
                    "count": items.len(),
                    "items": items,
                }))
            },
            |items| {
                let mut text = format!("short-term queue — {} row(s)\n", items.len());
                for item in items {
                    text.push_str(&format!(
                        "  #{} [{}] {}  {}\n",
                        item.id, item.status, item.pen, item.information
                    ));
                }
                text
            },
        ),
    )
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
    let out = server
        .with_store("forget", move |s| s.forget(&information, &pen))
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| json_ok(serde_json::to_value(out).unwrap_or_default()),
            |out| match (&out.target_key, &out.reason) {
                (Some(key), _) => format!("forget queued #{} for {}\n", out.id, key),
                (None, Some(reason)) => format!("forget discarded #{}: {reason}\n", out.id),
                _ => format!("forget #{} {}\n", out.id, out.status),
            },
        ),
    )
}

pub async fn short_term_forget(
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
            return Err(ApiError::bad(
                json,
                "a JSON body is required for short_term_forget",
            ));
        }
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let id = doc
        .get("id")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| ApiError::bad(json, "missing integer `id`"))?;
    let receipt = doc
        .get("receipt")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let out = server
        .with_store("short_term_forget", move |s| {
            s.short_term_forget(&pen, id, receipt.as_deref())
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| json_ok(serde_json::to_value(out).unwrap_or_default()),
            |out| match (&out.removed_key, &out.reason) {
                (Some(key), _) => format!("forget #{} removed {key}\n", out.item_id),
                (None, Some(reason)) => {
                    format!("forget #{} {}: {reason}\n", out.item_id, out.status)
                }
                _ => format!("forget #{} {}\n", out.item_id, out.status),
            },
        ),
    )
}
