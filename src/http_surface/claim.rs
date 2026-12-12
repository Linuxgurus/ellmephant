use super::*;

pub async fn claim_acquire(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let name = match doc.get("name").and_then(|v| v.as_str()) {
        Some(n) => n.to_string(),
        None => return Err(ApiError::bad(json, "missing `name`")),
    };
    // ★ THE OWNER IS THE PROVEN PEN, NEVER THE BODY (soma/ellmephant#197): a lease taken in a name
    // the caller cannot prove is a lease neither party can release — the row's owner is somebody
    // else, so `claim_release` refuses the one pen that actually holds it.
    let owner = proven_pen(&caller, json)?;
    if let Some(asserted) = doc.get("owner").and_then(|v| v.as_str()) {
        if !asserted.eq_ignore_ascii_case(&owner) {
            return Err(ApiError::bad(
                json,
                format!(
                    "`owner` is the proven pen: the body names `{asserted}` but this connection \
                     proves `{owner}` — a lease cannot be taken in another pen's name"
                ),
            ));
        }
    }
    let ttl = doc.get("ttl_seconds").and_then(|v| v.as_i64());
    match server
        .with_store("claim_acquire", move |s| {
            s.claim_acquire(&name, &owner, ttl)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(
                area = scope.area,
                name = %out.claim.name,
                owner = %out.claim.owner,
                won = out.won,
                "claim over http"
            );
            present(
                StatusCode::OK,
                json,
                &report(
                    out,
                    |out| serde_json::to_string(out).unwrap_or_default(),
                    |out| {
                        if out.won {
                            format!(
                                "claimed `{}` for {} until {}",
                                out.claim.name, out.claim.owner, out.claim.expires_at
                            )
                        } else {
                            format!(
                                "refused: `{}` held by {} until {}",
                                out.claim.name, out.claim.owner, out.claim.expires_at
                            )
                        }
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn claim_release(
    State(state): State<HttpState>,
    server: Server,
    Path(name): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let scope = authorize(&state, &headers, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(v) => v,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let owner = doc
        .as_ref()
        .and_then(|v| v.get("owner"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .or_else(|| params.maybe("owner").map(ToString::to_string));
    let Some(owner) = owner else {
        return Err(ApiError::new(
            json,
            StatusCode::BAD_REQUEST,
            "missing `owner`",
        ));
    };
    match server
        .with_store("claim_release", move |s| {
            s.claim_release(&name, &owner, None)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(
                area = scope.area,
                released = out.released,
                "claim release over http"
            );
            present(
                StatusCode::OK,
                json,
                &report(
                    out,
                    |out| serde_json::to_string(out).unwrap_or_default(),
                    |out| {
                        if out.released {
                            "released".to_string()
                        } else {
                            match &out.claim {
                                Some(c) => {
                                    format!("refused: held by {} until {}", c.owner, c.expires_at)
                                }
                                None => "refused: no such claim".to_string(),
                            }
                        }
                    },
                ),
            )
        }
        Err(e) => Err(ApiError::store(json, e)),
    }
}

pub async fn claims(
    State(_state): State<HttpState>,
    server: Server,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let name = params.maybe("name").map(ToString::to_string);
    match server
        .with_read(
            "claim_list",
            crate::store::audience::Reader::everything(),
            move |s| s.claims(name.as_deref()),
        )
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                rows,
                |rows| {
                    serde_json::to_string(&serde_json::json!({ "claims": rows }))
                        .unwrap_or_default()
                },
                |rows| {
                    if rows.is_empty() {
                        "no claims".to_string()
                    } else {
                        rows.iter()
                            .map(|c| {
                                format!(
                                    "{} {} held by {} (until {})",
                                    if c.live { "live" } else { "expired" },
                                    c.name,
                                    c.owner,
                                    c.expires_at
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}
