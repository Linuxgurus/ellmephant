use std::convert::Infallible;

use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::*;

const STREAM_LIMIT: i64 = 200;
const STREAM_POLL: std::time::Duration = std::time::Duration::from_millis(500);

pub(super) fn proven(caller: &crate::identity::Caller) -> Option<crate::names::Pen> {
    caller.proven().cloned()
}

pub async fn channel_list(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    let reader = reader_from(&caller);
    let pen = proven(&caller);
    let caller = pen.clone();
    let out = server
        .with_read("channel_list", reader, move |s| {
            let channels = s.channels()?;
            let unread = match caller.as_ref() {
                Some(p) => s.channel_unread(p)?,
                None => Vec::new(),
            };
            Ok((channels, unread))
        })
        .await;
    match out {
        Ok((channels, unread)) => present(
            StatusCode::OK,
            json,
            &report(
                (channels, unread, pen),
                |(channels, unread, listener)| {
                    serde_json::json!({
                        "channels": channels,
                        "unread": unread,
                        "listener": listener,
                    })
                    .to_string()
                },
                |(channels, unread, _)| {
                    let text = channels
                        .iter()
                        .map(|c| {
                            let n = unread
                                .iter()
                                .find(|u| u.channel == c.key)
                                .map_or(0, |u| u.count);
                            format!("#{} ({}) unread={n}", c.key, c.title)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{text}\n")
                },
            ),
        ),
        Err(e) => Err(ApiError::internal(json, e)),
    }
}

pub async fn channel_history(
    server: Server,
    caller: crate::identity::Caller,
    Path(channel): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let pen = proven_pen(&caller, json)?;
    let since = params
        .maybe("since")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let limit = params
        .maybe("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(50);
    let key =
        crate::names::ChannelKey::new(&channel).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let who = pen.clone();
    match server
        .with_store("channel_history", move |s| {
            s.channel_history(&who, &key, since, limit)
        })
        .await
    {
        Ok(rows) => present(
            StatusCode::OK,
            json,
            &report(
                (channel, rows),
                |(channel, rows)| {
                    serde_json::json!({ "channel": channel, "messages": rows }).to_string()
                },
                |(_, rows)| {
                    let text = rows
                        .iter()
                        .map(|m| format!("{} {}: {}", m.seq, m.pen, m.body))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{text}\n")
                },
            ),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn channel_send(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    Path(channel): Path<String>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(ApiError::bad(json, "a JSON body is required")),
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let Some(text) = doc
        .get("body")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
    else {
        return Err(ApiError::new(
            json,
            StatusCode::BAD_REQUEST,
            "`body` is required",
        ));
    };
    let reply_to = doc.get("reply_to").and_then(|v| v.as_i64());
    let chan =
        crate::names::ChannelKey::new(&channel).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let who = pen.clone();
    match server
        .with_store("channel_send", move |s| {
            s.channel_send(&who, &chan, &text, reply_to)
        })
        .await
    {
        Ok(msg) => present(
            StatusCode::OK,
            json,
            &viewed(&msg, |m| format!("sent #{} seq {}\n", m.channel, m.seq)),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}

pub async fn channel_wait(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let Some(pen) = proven(&caller) else {
        return Err(ApiError::new(
            json,
            StatusCode::UNAUTHORIZED,
            "refused: waiting needs a proven pen — send `X-Stet-From` and `X-Stet-Auth`",
        ));
    };
    let after = match params.maybe("after").and_then(|v| v.parse::<i64>().ok()) {
        Some(after) => after,
        None => {
            let who = pen.clone();
            match server
                .with_read("channel_wait", reader_from(&caller), move |s| {
                    s.channel_head(&who)
                })
                .await
            {
                Ok(head) => head,
                Err(e) => return Err(ApiError::internal(json, e)),
            }
        }
    };
    let timeout = params
        .maybe("timeout")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        .min(25);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    loop {
        let who = pen.clone();
        let rows = match server
            .with_read("channel_wait", reader_from(&caller), move |s| {
                s.channel_since(&who, after, 200)
            })
            .await
        {
            Ok(rows) => rows,
            Err(e) => return Err(ApiError::internal(json, e)),
        };
        if !rows.is_empty() || std::time::Instant::now() >= deadline {
            let truncated = rows.len() >= 200;
            return present(
                StatusCode::OK,
                json,
                &report(
                    (after, rows, truncated),
                    |(after, rows, truncated)| {
                        serde_json::json!({ "after": after, "messages": rows, "truncated": truncated })
                            .to_string()
                    },
                    |(_, rows, _)| {
                        let text = rows
                            .iter()
                            .map(|m| format!("#{} {}: {}", m.channel, m.pen, m.body))
                            .collect::<Vec<_>>()
                            .join("\n");
                        format!("{text}\n")
                    },
                ),
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    }
}

fn stream_cursor(params: &Params, headers: &HeaderMap) -> Result<Option<i64>, String> {
    if let Some(raw) = params.maybe("after") {
        return raw
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("bad `after`: {raw}"));
    }
    let raw = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    match raw {
        Some(raw) => raw
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("bad `Last-Event-ID`: {raw}")),
        None => Ok(None),
    }
}

fn stream_event(msg: crate::store::channel::Message) -> Event {
    let mut value = serde_json::to_value(&msg).unwrap_or_default();
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "pruned".to_string(),
            serde_json::json!(msg.pruned_at.is_some()),
        );
    }
    Event::default()
        .id(msg.seq.to_string())
        .event("message")
        .data(value.to_string())
}

pub async fn channel_stream(
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let pen = proven_pen(&caller, json)?;
    let explicit = match stream_cursor(&params, &headers) {
        Ok(cursor) => cursor,
        Err(e) => return Err(ApiError::bad(json, e)),
    };
    let after = match explicit {
        Some(after) => after,
        None => {
            let who = pen.clone();
            match server
                .with_read("channel_stream", reader_from(&caller), move |s| {
                    s.channel_head(&who)
                })
                .await
            {
                Ok(head) => head,
                Err(e) => return Err(ApiError::internal(json, e)),
            }
        }
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let reader = reader_from(&caller);
    let task = server.0.clone();
    tokio::spawn(async move {
        let mut after = after;
        loop {
            let who = pen.clone();
            let rows = match task
                .with_read("channel_stream", reader.clone(), move |s| {
                    s.channel_since(&who, after, STREAM_LIMIT)
                })
                .await
            {
                Ok(rows) => rows,
                Err(e) => {
                    let data = serde_json::json!({ "error": e.to_string() }).to_string();
                    let _ = tx.send(Ok(Event::default().event("error").data(data)));
                    return;
                }
            };
            let full = rows.len() >= STREAM_LIMIT as usize;
            for msg in rows {
                after = msg.seq;
                if tx.send(Ok(stream_event(msg))).is_err() {
                    return;
                }
            }
            if full {
                continue;
            }
            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(STREAM_POLL) => {}
            }
        }
    });
    Ok(Sse::new(UnboundedReceiverStream::new(rx))
        .keep_alive(KeepAlive::new())
        .into_response())
}

pub async fn channel_create(
    State(state): State<HttpState>,
    server: Server,
    caller: crate::identity::Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Body,
) -> ApiResult<Response> {
    let json = Params::parse(raw.as_deref()).json();
    authorize(&state, &headers, json)?;
    let pen = proven_pen(&caller, json)?;
    let doc = match json_body(&headers, body).await {
        Ok(Some(v)) => v,
        _ => return Err(ApiError::bad(json, "a JSON body is required")),
    };
    let field = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
    let (Some(channel), Some(title)) = (field("channel"), field("title")) else {
        return Err(ApiError::bad(json, "`channel` and `title` are required"));
    };
    let key =
        crate::names::ChannelKey::new(&channel).map_err(|e| ApiError::bad(json, e.to_string()))?;
    let (who, title2) = (pen.clone(), title.clone());
    match server
        .with_store("channel_create", move |s| {
            s.channel_create(&who, &key, &title2)
        })
        .await
    {
        Ok(row) => present(
            StatusCode::OK,
            json,
            &viewed(&row, |row| {
                format!("created #{} ({})\n", row.key, row.title)
            }),
        ),
        Err(e) => Err(ApiError::bad(json, e)),
    }
}
