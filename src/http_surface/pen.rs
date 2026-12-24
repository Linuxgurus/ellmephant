use super::*;

pub async fn pen_mint(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = match caller
        .pen_or("refused: minting needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`")
    {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        name: String,
        kind: String,
    }
    let ask: Ask = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
    };
    let name = crate::names::Pen::new(&ask.name).map_err(|e| ApiError::bad(json, e.to_string()))?;
    match server
        .with_store("pen_mint", move |s| s.mint(&caller, &name, &ask.kind))
        .await
    {
        Ok(minted) => {
            tracing::info!(
                area = scope.area,
                pen = %minted.name,
                parent = %minted.parent,
                "pen minted over http"
            );
            present(
                StatusCode::CREATED,
                json,
                &viewed(&minted, |m| {
                    format!(
                        "minted {} ({}) under {}\nsecret (shown once): {}\n",
                        m.name, m.kind, m.parent, m.secret
                    )
                }),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn pen_rotate(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = match caller.pen_or(
        "refused: rotating a credential needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`",
    ) {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        pen: Option<String>,
    }
    let ask: Ask = if bytes.iter().all(u8::is_ascii_whitespace) {
        Ask { pen: None }
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(a) => a,
            Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
        }
    };
    let target = match ask.pen {
        Some(pen) => {
            crate::names::Pen::new(&pen).map_err(|e| ApiError::bad(json, e.to_string()))?
        }
        None => caller.clone(),
    };
    let for_store = target.clone();
    match server
        .with_store("pen_rotate", move |s| {
            s.rotate_credential(&caller, &for_store)
        })
        .await
    {
        Ok(secret) => {
            tracing::info!(area = scope.area, pen = %target, "credential rotated over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (target, secret),
                    |(target, secret)| {
                        serde_json::json!({
                            "pen": target,
                            "secret": secret,
                            "status": "pending"
                        })
                        .to_string()
                    },
                    |(target, secret)| {
                        format!("rotated {target}; new secret (shown once): {secret}\n")
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn pen_confirm(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = match caller.pen_or(
        "refused: confirming a rotation needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`",
    ) {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let Some(proof) = crate::identity::proof(&headers).map(str::to_string) else {
        return Err(ApiError::new(
            json,
            StatusCode::UNAUTHORIZED,
            "refused: confirming a rotation needs the pending secret in `X-Stet-Auth`",
        ));
    };
    let for_store = caller.clone();
    match server
        .with_store("pen_confirm", move |s| {
            s.confirm_credential(&for_store, &proof)
        })
        .await
    {
        Ok(was_pending) => {
            tracing::info!(area = scope.area, pen = %caller, was_pending, "credential rotation confirmed over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (caller, was_pending),
                    |(pen, was_pending)| {
                        serde_json::json!({
                            "pen": pen,
                            "status": "confirmed",
                            "was_pending": was_pending
                        })
                        .to_string()
                    },
                    |(pen, _)| {
                        format!(
                            "confirmed rotation for {pen}; the previous secret is dead on the next call.\n"
                        )
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn whois(
    server: Server,
    caller: crate::identity::Caller,
    Path(pen): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let viewer = match caller.proven() {
        Some(name) => name.clone(),
        None => crate::names::Pen::new(crate::identity::ANONYMOUS)
            .map_err(|e| ApiError::bad(json, e.to_string()))?,
    };
    let pen = crate::names::Pen::new(&pen).map_err(|e| ApiError::bad(json, e.to_string()))?;
    match server
        .with_read("whois", reader_from(&caller), move |s| {
            s.whois(&viewer, &pen)
        })
        .await
    {
        Ok(facts) => present(
            StatusCode::OK,
            json,
            &report(
                facts,
                |facts| {
                    serde_json::to_value(facts)
                        .unwrap_or(serde_json::Value::Null)
                        .to_string()
                },
                |facts| {
                    format!(
                        "{}\n  {:<10}{}\n  {:<10}{}\n  {:<10}{}\n  {:<10}{}\n  {:<10}{} row(s)\n  {:<10}{}\n",
                        facts.name,
                        "kind",
                        facts.kind,
                        "parent",
                        facts.parent.as_deref().unwrap_or("(root)"),
                        "created",
                        facts.created,
                        "state",
                        facts
                            .ceased
                            .as_deref()
                            .map(|c| format!("retired {c}"))
                            .unwrap_or_else(|| "live".to_string()),
                        "owns",
                        facts.owns,
                        "relation",
                        facts.relation.as_deref().unwrap_or("(no common root)"),
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn pen_freeze(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let caller = match caller
        .pen_or("refused: freezing needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`")
    {
        Ok(name) => name.clone(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        pen: String,
    }
    let ask: Ask = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
    };
    let target =
        crate::names::Pen::new(&ask.pen).map_err(|e| ApiError::bad(json, e.to_string()))?;
    match server
        .with_store("pen_freeze", move |s| s.freeze(&caller, &target))
        .await
    {
        Ok(frozen) => {
            tracing::info!(area = scope.area, pen = %frozen.pen, "pen frozen over http");
            present(
                StatusCode::OK,
                json,
                &viewed(&frozen, |f| {
                    format!(
                        "frozen {} at {} by {}
",
                        f.pen, f.frozen_at, f.frozen_by
                    )
                }),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn pen_unfreeze(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    authorize(&state, &headers, json)?;
    let caller = proven_pen(&caller, json)?;
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        pen: String,
    }
    let ask: Ask = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
    };
    let target =
        crate::names::Pen::new(&ask.pen).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let for_store = target.clone();
    match server
        .with_store("pen_unfreeze", move |s| s.unfreeze(&caller, &for_store))
        .await
    {
        Ok(()) => present(
            StatusCode::OK,
            json,
            &report(
                target,
                |pen| serde_json::json!({ "pen": pen, "status": "unfrozen" }).to_string(),
                |pen| {
                    format!(
                        "unfrozen {pen}
"
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn whoami(caller: crate::identity::Caller) -> ApiResult<Response> {
    let (doc, text) = match caller.denied() {
        None => match caller.proven() {
            Some(name) => {
                let text = format!("{name} (proven)\n");
                (
                    serde_json::json!({ "asserted_by": name.as_str(), "proven": true }),
                    text,
                )
            }
            None => (
                serde_json::json!({ "asserted_by": crate::identity::ANONYMOUS, "proven": false }),
                format!("{} (not proven)\n", crate::identity::ANONYMOUS),
            ),
        },
        Some(crate::identity::Denied::Unavailable(why)) => {
            return Err(ApiError::new(
                true,
                StatusCode::SERVICE_UNAVAILABLE,
                format!("authentication is unavailable: {why}"),
            ));
        }
        Some(crate::identity::Denied::Forged(claimed)) => {
            let mut doc = serde_json::json!({
                "asserted_by": crate::identity::ANONYMOUS,
                "proven": false,
            });
            doc["claimed"] = serde_json::json!(claimed);
            doc["problem"] = serde_json::json!("the X-Stet-Auth proof is missing or wrong");
            let text = format!(
                "{} (not proven; claimed `{claimed}`)\n",
                crate::identity::ANONYMOUS
            );
            (doc, text)
        }
    };
    present(
        StatusCode::OK,
        true,
        &report(
            (doc, text),
            |(doc, _)| doc.to_string(),
            |(_, text)| text.clone(),
        ),
    )
}

pub async fn memory_health(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    match server
        .with_read("memory_health", reader_from(&caller), |s| s.health())
        .await
    {
        Ok(health) => present(StatusCode::OK, json, &viewed(&health, health_text)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn stats(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let reader = reader_from(&caller);
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let with_tags = params.flag("tags");
    match server
        .with_read("memory_stats", reader, move |s| s.stats(with_tags))
        .await
    {
        Ok(stats) => present(StatusCode::OK, json, &viewed(&stats, stats_text)),
        Err(e) => Err(ApiError::store(json, e)),
    }
}
