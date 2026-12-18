use super::*;

pub async fn mail_send(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let scope = authorize(&state, &headers, json)?;
    // ★ THE CALLER IS PROVEN THE SAME WAY AS mail_inbox (soma/ellmephant#330): the body's `sender`
    // is only a claim, never the identity stamp. A differing sender needs a live grant, checked in
    // the store by `may_send_as`, or it is refused with the same sentence the MCP door gives.
    let proven = caller
        .pen_or(
            "refused: sending mail needs a proven pen — send `X-Stet-From` and `X-Stet-Auth` \
             (a body `sender` is a claim, not a proof)",
        )
        .map(ToString::to_string)
        .map_err(|r| refusal_response(json, r, StatusCode::FORBIDDEN))?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let field = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
    let (Some(sender), Some(recipient), Some(letter)) =
        (field("sender"), field("recipient"), field("body"))
    else {
        return Err(ApiError::bad(
            json,
            "`sender`, `recipient` and `body` are required",
        ));
    };
    let subject = field("subject").unwrap_or_default();
    let encoding = field("encoding").unwrap_or_else(|| "text".to_string());
    let to = recipient.clone();
    match server
        .with_store("mail_send", move |s| {
            s.mail_send(&proven, &sender, &recipient, &subject, &letter, &encoding)
        })
        .await
    {
        Ok(out) => {
            tracing::info!(area = scope.area, seq = out.seq, to = %to, "letter over http");
            present(
                StatusCode::OK,
                json,
                &report(
                    (out, to),
                    |(out, _)| serde_json::to_string(out).unwrap_or_default(),
                    |(out, to)| format!("letter {} written to `{to}`", out.seq),
                ),
            )
        }
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

#[allow(clippy::result_large_err)]
pub(super) fn mail_reader_identity(
    caller: &crate::identity::Caller,
    json: bool,
) -> ApiResult<String> {
    caller
        .pen_or("refused: reading mail needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`")
        .map(ToString::to_string)
        .map_err(|r| refusal_response(json, r, StatusCode::FORBIDDEN))
}

fn mail_table(rows: &[crate::store::mail::Envelope]) -> String {
    let mut out = String::from("| seq | at | read | from | title |\n|---|---|---|---|---|\n");
    for r in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            r.seq,
            r.at,
            if r.read { "yes" } else { "no" },
            r.sender.replace('|', "\\|"),
            r.subject.replace('|', "\\|"),
        ));
    }
    out
}

fn mail_page_json(head: i64, unread: i64, rows: &[crate::store::mail::Envelope]) -> String {
    serde_json::json!({
        "head": head,
        "unread": unread,
        "letters": rows,
    })
    .to_string()
}

pub async fn mail_index(
    State(_state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let before = params.maybe("before").and_then(|v| v.parse::<i64>().ok());
    let count = params
        .maybe("count")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_usize)
        .clamp(1, 500);
    let reader = mail_reader_identity(&caller, json)?;
    match server
        .with_read("mail_index", reader_from(&caller), move |s| {
            Ok((
                s.mail_index(&reader, before, count)?,
                s.mail_head(&reader)?,
                s.mail_unread(&reader)?,
            ))
        })
        .await
    {
        Ok((rows, head, unread)) => present(
            StatusCode::OK,
            json,
            &report(
                (head, unread, rows),
                |(head, unread, rows)| mail_page_json(*head, *unread, rows),
                |(head, unread, rows)| {
                    format!("{unread} unread, head {head}\n{}", mail_table(rows))
                },
            ),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn mail_search(
    State(_state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let Some(needle) = params.maybe("needle").map(ToString::to_string) else {
        return Err(ApiError::new(
            json,
            StatusCode::BAD_REQUEST,
            "`needle` is required",
        ));
    };
    let before = params.maybe("before").and_then(|v| v.parse::<i64>().ok());
    let count = params
        .maybe("count")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_usize)
        .clamp(1, 500);
    let reader = mail_reader_identity(&caller, json)?;
    match server
        .with_read("mail_search", reader_from(&caller), move |s| {
            Ok((
                s.mail_search(&reader, &needle, before, count)?,
                s.mail_head(&reader)?,
                s.mail_unread(&reader)?,
            ))
        })
        .await
    {
        Ok((rows, head, unread)) => present(
            StatusCode::OK,
            json,
            &report(
                (head, unread, rows),
                |(head, unread, rows)| mail_page_json(*head, *unread, rows),
                |(_, _, rows)| mail_table(rows),
            ),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn mail_next(
    State(_state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let after = params.maybe("after").and_then(|v| v.parse::<i64>().ok());
    let wait = params
        .maybe("wait_seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0_u64)
        .min(crate::store::mail::MAX_WAIT_SECONDS);
    let reader = mail_reader_identity(&caller, json)?;
    match server.mail_next_wait(&reader, after, wait).await {
        Ok((letter, unread)) => present(
            StatusCode::OK,
            json,
            &report(
                (letter, unread),
                |(letter, unread)| {
                    serde_json::json!({ "unread": unread, "letter": letter }).to_string()
                },
                |(letter, _)| match letter {
                    Some(letter) => letter.body.clone(),
                    None => "no unread mail".to_string(),
                },
            ),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn mail_get(
    State(_state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    axum::extract::Path(seq): axum::extract::Path<i64>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let reader = mail_reader_identity(&caller, json)?;
    match server
        .with_store("mail_get", move |s| s.mail_get(&reader, seq))
        .await
    {
        Ok((Some(letter), unread)) => present(
            StatusCode::OK,
            json,
            &report(
                (letter, unread),
                |(letter, unread)| {
                    serde_json::json!({ "unread": unread, "letter": letter }).to_string()
                },
                |(letter, _)| letter.body.clone(),
            ),
        ),
        Ok((None, _)) => Err(ApiError::not_found(json, "no such letter")),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn mail_prune(
    State(state): State<HttpState>,
    server: Server,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    authorize(&state, &headers, json)?;
    let keep_days = params
        .maybe("keep_days")
        .and_then(|v| v.parse().ok())
        .unwrap_or(14_i64);
    match server
        .with_store("mail_prune", move |s| s.mail_prune(keep_days))
        .await
    {
        Ok(removed) => present(
            StatusCode::OK,
            json,
            &report(
                (removed, keep_days),
                |(removed, _)| serde_json::json!({ "removed": removed }).to_string(),
                |(removed, keep_days)| {
                    format!("pruned {removed} letter(s) older than {keep_days}d")
                },
            ),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn mail_surrogate_grant(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    authorize(&state, &headers, json)?;
    let caller = match caller.pen_or(
        "refused: granting a name needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`",
    ) {
        Ok(name) => name.to_string(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        grantor: String,
        surrogate: String,
        #[serde(default)]
        scopes: Option<String>,
        #[serde(default)]
        expires_at: Option<String>,
        #[serde(default)]
        note: Option<String>,
    }
    let ask: Ask = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
    };
    if !caller.eq_ignore_ascii_case(ask.grantor.trim()) {
        return Err(ApiError::new(
            json,
            StatusCode::FORBIDDEN,
            format!(
                "refused: `{caller}` may grant its OWN name only; `{}` must grant itself",
                ask.grantor
            ),
        ));
    }
    let scopes = ask.scopes.unwrap_or_else(|| "send".to_string());
    match server
        .with_store("mail_surrogate_grant", move |s| {
            s.mail_grant(
                &ask.grantor,
                &ask.surrogate,
                &scopes,
                ask.expires_at.as_deref(),
                ask.note.as_deref(),
            )
        })
        .await
    {
        Ok(grant) => present(
            StatusCode::CREATED,
            json,
            &report(
                grant,
                |grant| {
                    serde_json::to_value(grant)
                        .unwrap_or(serde_json::Value::Null)
                        .to_string()
                },
                |_| "granted\n".to_string(),
            ),
        ),
        Err(e) => Err(ApiError::bad(json, &e)),
    }
}

pub async fn mail_surrogate_revoke(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    authorize(&state, &headers, json)?;
    let caller = match caller.pen_or("refused: revoking needs a proven pen") {
        Ok(name) => name.to_string(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let bytes = match body_bytes(body).await {
        Ok(b) => b,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    #[derive(serde::Deserialize)]
    struct Ask {
        grantor: String,
        surrogate: String,
    }
    let ask: Ask = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => return Err(ApiError::bad(json, format!("bad JSON: {e}"))),
    };
    if !caller.eq_ignore_ascii_case(ask.grantor.trim()) {
        return Err(ApiError::new(
            json,
            StatusCode::FORBIDDEN,
            format!("refused: `{caller}` may revoke its OWN grants only"),
        ));
    }
    match server
        .with_store("mail_surrogate_revoke", move |s| {
            s.mail_revoke(&ask.grantor, &ask.surrogate)
        })
        .await
    {
        Ok(n) => present(
            StatusCode::OK,
            json,
            &report(
                n,
                |n| serde_json::json!({ "revoked": n }).to_string(),
                |n| format!("revoked {n}\n"),
            ),
        ),
        Err(e) => Err(ApiError::bad(json, &e)),
    }
}

pub async fn mail_surrogate_list(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    authorize(&state, &headers, json)?;
    let caller = match caller.pen_or("refused: listing grants needs a proven pen") {
        Ok(name) => name.to_string(),
        Err(r) => return Err(refusal_response(json, r, StatusCode::UNAUTHORIZED)),
    };
    let subject = params
        .maybe("surrogate")
        .map(ToString::to_string)
        .unwrap_or(caller);
    match server
        .with_read(
            "mail_surrogate_list",
            crate::store::audience::Reader::pen(&subject),
            move |s| s.mail_surrogates_of(&subject),
        )
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                rows,
                |rows| {
                    serde_json::to_value(rows)
                        .unwrap_or(serde_json::Value::Null)
                        .to_string()
                },
                |rows| format!("{}\n", rows.len()),
            ),
        ),
        Err(e) => Err(ApiError::bad(json, &e)),
    }
}
