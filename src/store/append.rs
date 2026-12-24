use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::embed::projection;
use crate::error::{Error, Result};
use crate::names::{Audience, Key, Pen};
use crate::store::links::Kind;

#[derive(Debug, Clone, Serialize)]
pub struct Appended {
    pub key: Key,
    pub appended: bool,
    pub line: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Advisory, never a refusal: `None` means the resulting body is under every threshold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<crate::store::style::StyleHint>,
}

pub fn append(
    conn: &Connection,
    key: &Key,
    line: &str,
    acted_by: Option<&Pen>,
    force: bool,
) -> Result<Appended> {
    let key = Key::slug(key.as_str());
    let line = checked_line(line)?;
    let tx = conn.unchecked_transaction()?;
    crate::store::may_write(&tx, &key, acted_by)?;

    let Some(stored) = load_stored(&tx, &key)? else {
        return Err(Error::NotFound(format!(
            "{key} — an append CONTINUES a subject. To start one, `memory_upsert` with a key, a \
             title and a body; the next line can then be an append."
        )));
    };
    if carries(&stored.body, line) {
        return Ok(Appended {
            key,
            appended: false,
            line: line.to_string(),
            version: None,
            style: None,
        });
    }
    let next = format!("{}\n{line}", stored.body.trim_end());
    if !force && let Some(hint) = crate::store::shape::record_hint(&next, &key) {
        return Err(Error::Invalid(crate::store::shape::refusal(&hint, &key)));
    }
    super::guard_protected(
        &tx,
        &key,
        &stored.tags,
        &crate::store::Patch::default(),
        acted_by,
    )?;
    refuse_oversized(&key, &next)?;
    crate::store::allusion::guard_allusion(
        &tx,
        &key,
        &stored.audience,
        &next,
        Some((&stored.audience, stored.body.as_str())),
    )?;

    let version = apply_line(&tx, &stored, &key, line, &next, acted_by)?;
    tx.commit()?;

    let style = (!crate::store::style::is_identity(&key))
        .then(|| crate::store::style::style_hint(&next))
        .flatten();
    Ok(Appended {
        key,
        appended: true,
        line: line.to_string(),
        version: Some(version),
        style,
    })
}

struct Stored {
    id: i64,
    title: String,
    body: String,
    tags: Vec<String>,
    audience: Audience,
}

fn checked_line(line: &str) -> Result<&str> {
    let line = line.trim();
    if line.is_empty() {
        return Err(Error::Invalid(
            "append needs a line: an empty append writes nothing".into(),
        ));
    }
    if line.contains('\n') {
        return Err(Error::Invalid(
            "append takes ONE line: send one call per line, so each line is a fact the row can \
             carry and a reader can quote"
                .into(),
        ));
    }
    Ok(line)
}

fn load_stored(tx: &Connection, key: &str) -> Result<Option<Stored>> {
    Ok(tx
        .query_row(
            "SELECT id, title, body, tags, audience FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![key],
            |r| {
                Ok(Stored {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    body: r.get(2)?,
                    tags: crate::store::tags::decode(&r.get::<_, String>(3)?),
                    audience: r.get(4)?,
                })
            },
        )
        .optional()?)
}

fn refuse_oversized(key: &str, next: &str) -> Result<()> {
    if next.chars().count() > crate::store::MAX_BODY_CHARS {
        return Err(Error::TooLarge(format!(
            "{key} would pass {} chars: a subject this large is several subjects — write the new one \
             as its own memory and link the two with `[[{key}]]`",
            crate::store::MAX_BODY_CHARS
        )));
    }
    Ok(())
}

fn apply_line(
    tx: &Connection,
    stored: &Stored,
    key: &Key,
    line: &str,
    next: &str,
    acted_by: Option<&Pen>,
) -> Result<i64> {
    let version = crate::store::version::snapshot(
        tx,
        Kind::Memory,
        stored.id,
        key,
        Some(&format!("appended one line: {line}")),
    )?;
    tx.execute(
        "UPDATE memory SET body = ?2, edited_by = ?3, updated = datetime('now') WHERE id = ?1",
        params![stored.id, next, acted_by],
    )?;
    crate::store::write_links(tx, stored.id, key, next)?;
    let doc = projection::embed_document(key, &stored.title, next);
    crate::store::encode::enqueue(
        tx,
        &Kind::Memory.keyslug(key),
        &doc,
        crate::store::encode::PRIORITY_LIVE,
    )?;
    Ok(version)
}

fn carries(body: &str, line: &str) -> bool {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let want = squash(line);
    body.lines().map(squash).any(|have| have == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_already_present_is_a_retry_and_whitespace_does_not_hide_it() {
        assert!(carries("one fact\nsecond  fact", "second fact"));
        assert!(
            !carries("One Fact", "one  fact"),
            "case is part of the fact"
        );
        assert!(carries("One  Fact", "One Fact"));
        assert!(!carries("one fact", "one fact and more"));
        assert!(!carries("", "anything"));
    }
}
