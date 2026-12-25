use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;

use super::Item;

/// Record what one claimed item became: `create`/`rewrite` file it against an existing,
pub(super) fn previous_body_chars(conn: &Connection, key: &str) -> Result<Option<i64>> {
    let content: Option<String> = conn
        .query_row(
            "SELECT content FROM memory_version
              WHERE type = 'memory' AND key = ?1
              ORDER BY n DESC LIMIT 1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(content
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.get("body")
                .and_then(|b| b.as_str())
                .map(|b| b.chars().count() as i64)
        }))
}

pub(super) fn body_chars(conn: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT length(body) FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn record_decision(
    conn: &Connection,
    item: &Item,
    action: &str,
    outcome: &str,
    before_chars: Option<i64>,
    after_chars: Option<i64>,
    now: &str,
) -> Result<()> {
    // record_list/record_search are unscoped: this row must stay content-free.
    // Never carry memory keys, titles, bodies, or caller-supplied reason text.
    let detail = serde_json::json!({
        "action": action,
        "outcome": outcome,
        "item_id": item.id,
        "before_chars": before_chars,
        "after_chars": after_chars,
    })
    .to_string();
    let summary = format!("short_term #{} {} -> {}", item.id, action, outcome);
    let subject = format!("short_term:{}", item.id);
    let dedupe = format!("short_term:{}:receipt", item.id);
    crate::store::record::append(
        conn,
        &crate::store::record::NewRecord {
            source: "consolidator",
            kind: "run",
            level: Some("info"),
            status: Some(outcome),
            summary: &summary,
            detail: Some(&detail),
            payload: None,
            subject: Some(&subject),
            trace_id: None,
            dedupe_key: Some(&dedupe),
            actor: None,
            promoted_to: None,
            keep_until: None,
        },
        now,
    )?;
    Ok(())
}
