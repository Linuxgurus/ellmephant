use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::embed::projection;
use crate::error::{Error, Result};
use crate::names::{Key, Pen};

pub(in crate::store) static LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[([a-z0-9-]+)\]\]").expect("link regex is valid"));

pub(crate) fn spans(s: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut start = 0;
    for (i, ch) in s.char_indices() {
        if ch == '`' {
            out.push((in_code, &s[start..i]));
            in_code = !in_code;
            start = i + 1;
        }
    }
    out.push((in_code, &s[start..]));
    out
}

pub use super::kind::Kind;

/// Fixed, queryable prefix for edges migrated from the old `[[key]]` prose tokens (#523).
pub const LEGACY_WHY_PREFIX: &str = "legacy [[link]]";

/// The exact reason every migrated edge carries while it is unjudged.
pub const LEGACY_WHY: &str = "legacy [[link]] (unjudged)";

pub const MAX_WHY_CHARS: usize = 120;

/// Bare placeholders that state no relationship. Refused case-insensitively.
pub const GENERIC_WHYS: &[&str] = &["related", "see also", "similar", "see", "link", "links"];

pub fn extract_links(body: &str) -> Vec<(Kind, String)> {
    let mut seen = Vec::new();
    for (is_code, segment) in spans(body) {
        if is_code {
            continue;
        }
        for cap in LINK_RE.captures_iter(segment) {
            let target = (Kind::Memory, cap[1].to_string());
            if !seen.contains(&target) {
                seen.push(target);
            }
        }
    }
    seen
}

pub fn strip_links(s: &str) -> String {
    spans(s)
        .into_iter()
        .map(|(is_code, segment)| {
            if is_code {
                segment.to_string()
            } else {
                LINK_RE.replace_all(segment, "").into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`")
}

/// Drop backticked code spans, keeping the prose around them. Used by readers that measure the
/// author's words: a code span is evidence, never glue.
pub fn strip_code_spans(s: &str) -> String {
    spans(s)
        .into_iter()
        .filter(|(is_code, _)| !is_code)
        .map(|(_, segment)| segment)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Replace every ACTIVE prose `[[key]]` token with its plain key text, leaving code spans
/// byte-for-byte untouched. Returns `(new_body, replaced_tokens)`. Used when a row is written:
/// legacy bodies keep their inert tokens until their next update.
pub(crate) fn strip_active_tokens(body: &str) -> (String, usize) {
    let mut replaced = 0usize;
    let out = spans(body)
        .into_iter()
        .map(|(is_code, segment)| {
            if is_code {
                segment.to_string()
            } else {
                LINK_RE
                    .replace_all(segment, |caps: &regex::Captures| {
                        replaced += 1;
                        caps[1].to_string()
                    })
                    .into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`");
    (out, replaced)
}

/// Strip active prose tokens for storage, returning the body unchanged when there are none.
pub(crate) fn strip_active(body: &str) -> String {
    let (out, replaced) = strip_active_tokens(body);
    if replaced == 0 {
        body.to_string()
    } else {
        debug_assert!(verify_strip(body, &out), "strip changed more than tokens");
        out
    }
}

/// Proof that stripping changed ONLY token occurrences: code spans are byte-identical and every
/// prose segment keeps its literal chunks in order, with each `[[key]]` replaced by `key`.
pub(crate) fn verify_strip(original: &str, stripped: &str) -> bool {
    let old = spans(original);
    let new = spans(stripped);
    if old.len() != new.len() {
        return false;
    }
    for ((old_code, old_seg), (new_code, new_seg)) in old.into_iter().zip(new) {
        if old_code != new_code {
            return false;
        }
        if old_code {
            if old_seg != new_seg {
                return false;
            }
            continue;
        }
        let mut expected = String::new();
        let mut last = 0usize;
        for cap in LINK_RE.captures_iter(old_seg) {
            let whole = cap.get(0).expect("whole match");
            expected.push_str(&old_seg[last..whole.start()]);
            expected.push_str(&cap[1]);
            last = whole.end();
        }
        expected.push_str(&old_seg[last..]);
        if expected != new_seg {
            return false;
        }
    }
    true
}

pub fn validate_why(raw: &str) -> Result<String> {
    let why = raw.trim();
    if why.is_empty() {
        return Err(Error::Invalid(
            "`why` is required: say how the two memories relate, one line".into(),
        ));
    }
    if why.contains('\n') || why.contains('\r') {
        return Err(Error::Invalid("`why` must be ONE line: no newlines".into()));
    }
    let chars = why.chars().count();
    if chars > MAX_WHY_CHARS {
        return Err(Error::Invalid(format!(
            "`why` is too long: {chars} chars (limit {MAX_WHY_CHARS}); say how they relate, not the \
             story — evidence belongs in a body"
        )));
    }
    let lower = why.to_lowercase();
    if GENERIC_WHYS.iter().any(|generic| lower == *generic) {
        return Err(Error::Invalid(format!(
            "`why` must say HOW the rows relate, not a bare placeholder like `{why}`"
        )));
    }
    Ok(why.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub key: String,
    pub title: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkChange {
    pub a: Key,
    pub b: Key,
    pub why: String,
    pub created: bool,
    pub updated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnlinkOutcome {
    pub a: Key,
    pub b: Key,
    pub removed: bool,
}

fn canonical<'a>(a: &'a Key, b: &'a Key) -> (&'a Key, &'a Key) {
    if a.as_str() <= b.as_str() {
        (a, b)
    } else {
        (b, a)
    }
}

fn live_id(conn: &Connection, key: &Key) -> Result<i64> {
    conn.query_row(
        "SELECT id FROM memory
          WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
        params![key],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(key.to_string()))
}

fn pair_ids(conn: &Connection, a: &Key, b: &Key) -> Result<(i64, i64)> {
    let a_id = live_id(conn, a)?;
    let b_id = live_id(conn, b)?;
    Ok(if a_id < b_id {
        (a_id, b_id)
    } else {
        (b_id, a_id)
    })
}

/// Insert or update one undirected judged edge inside an existing transaction.
pub(in crate::store) fn relate_tx(
    tx: &Connection,
    a: &Key,
    b: &Key,
    why: &str,
    caller: Option<&Pen>,
) -> Result<LinkChange> {
    let why = validate_why(why)?;
    let (lo, hi) = canonical(a, b);
    if lo == hi {
        return Err(Error::Invalid(format!(
            "a memory cannot relate to itself: `{lo}`"
        )));
    }
    super::may_write(tx, lo.as_str(), caller)?;
    super::may_write(tx, hi.as_str(), caller)?;
    super::guard_protected_lease(tx, lo.as_str(), caller)?;
    super::guard_protected_lease(tx, hi.as_str(), caller)?;
    let (a_id, b_id) = pair_ids(tx, lo, hi)?;
    let actor = caller.map(Pen::as_str).unwrap_or("anonymous").to_string();
    let existing: Option<String> = tx
        .query_row(
            "SELECT why FROM memory_link WHERE a_id = ?1 AND b_id = ?2",
            params![a_id, b_id],
            |r| r.get(0),
        )
        .optional()?;
    match existing {
        Some(current) if current == why => Ok(LinkChange {
            a: lo.clone(),
            b: hi.clone(),
            why,
            created: false,
            updated: false,
        }),
        Some(_) => {
            tx.execute(
                "UPDATE memory_link
                    SET why = ?3, asserted_by = ?4, asserted_at = datetime('now')
                  WHERE a_id = ?1 AND b_id = ?2",
                params![a_id, b_id, why, actor],
            )?;
            Ok(LinkChange {
                a: lo.clone(),
                b: hi.clone(),
                why,
                created: false,
                updated: true,
            })
        }
        None => {
            tx.execute(
                "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
                 VALUES (?1, ?2, ?3, ?4, datetime('now'))",
                params![a_id, b_id, why, actor],
            )?;
            Ok(LinkChange {
                a: lo.clone(),
                b: hi.clone(),
                why,
                created: true,
                updated: false,
            })
        }
    }
}

pub fn relate(conn: &Connection, a: &Key, b: &Key, why: &str, caller: &Pen) -> Result<LinkChange> {
    let why = validate_why(why)?;
    let tx = conn.unchecked_transaction()?;
    let out = relate_tx(&tx, a, b, &why, Some(caller))?;
    tx.commit()?;
    Ok(out)
}

pub fn unrelate(conn: &Connection, a: &Key, b: &Key, caller: &Pen) -> Result<UnlinkOutcome> {
    let (lo, hi) = canonical(a, b);
    if lo == hi {
        return Err(Error::Invalid(format!(
            "a memory cannot be unrelated from itself: `{lo}`"
        )));
    }
    let tx = conn.unchecked_transaction()?;
    super::may_write(&tx, lo.as_str(), Some(caller))?;
    super::may_write(&tx, hi.as_str(), Some(caller))?;
    super::guard_protected_lease(&tx, lo.as_str(), Some(caller))?;
    super::guard_protected_lease(&tx, hi.as_str(), Some(caller))?;
    let (a_id, b_id) = pair_ids(&tx, lo, hi)?;
    let removed = tx.execute(
        "DELETE FROM memory_link WHERE a_id = ?1 AND b_id = ?2",
        params![a_id, b_id],
    )? > 0;
    tx.commit()?;
    Ok(UnlinkOutcome {
        a: lo.clone(),
        b: hi.clone(),
        removed,
    })
}

/// One undirected neighbour list for `key`, same from either side. Only live neighbours appear.
pub fn links_of(conn: &Connection, key: &str) -> Result<Vec<Link>> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM memory WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(id) = id else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(
        "SELECT m.key, m.title, l.why
           FROM memory_link l
           JOIN memory m ON m.id = CASE WHEN l.a_id = ?1 THEN l.b_id ELSE l.a_id END
          WHERE (l.a_id = ?1 OR l.b_id = ?1)
            AND (m.keep_until IS NULL OR m.keep_until > datetime('now'))
          ORDER BY m.key",
    )?;
    let rows = stmt.query_map(params![id], |r| {
        Ok(Link {
            key: r.get(0)?,
            title: r.get(1)?,
            why: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Remap every edge touching `loser` onto `survivor`; `OR IGNORE` collisions, but a judged `why`
/// beats the legacy sentinel, and self-edges are dropped. The loser row's edges are removed.
pub(in crate::store) fn remap_merge_edges(
    tx: &Connection,
    loser: i64,
    survivor: i64,
) -> Result<usize> {
    let rows: Vec<(i64, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT CASE WHEN a_id = ?1 THEN b_id ELSE a_id END, why, asserted_by, asserted_at
               FROM memory_link WHERE a_id = ?1 OR b_id = ?1",
        )?;
        let mapped = stmt.query_map(params![loser], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.execute(
        "DELETE FROM memory_link WHERE a_id = ?1 OR b_id = ?1",
        params![loser],
    )?;
    let mut moved = 0usize;
    for (other, why, by, at) in rows {
        if other == survivor {
            continue;
        }
        let (a_id, b_id) = if other < survivor {
            (other, survivor)
        } else {
            (survivor, other)
        };
        tx.execute(
            "INSERT INTO memory_link (a_id, b_id, why, asserted_by, asserted_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(a_id, b_id) DO UPDATE SET
                 why = excluded.why,
                 asserted_by = excluded.asserted_by,
                 asserted_at = excluded.asserted_at
              WHERE memory_link.why LIKE ?6 AND excluded.why NOT LIKE ?6",
            params![a_id, b_id, why, by, at, format!("{LEGACY_WHY_PREFIX}%")],
        )?;
        moved += 1;
    }
    Ok(moved)
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeInto {
    pub from: Key,
    pub into: Key,
    pub bodies: usize,
    pub integrated: Vec<String>,
}

fn missing_lines(from: &str, into: &str) -> Vec<String> {
    let into = squash(into);
    let mut out: Vec<String> = Vec::new();
    for line in from.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let line = squash(line);
        if !line.is_empty() && !into.contains(&line) && !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn merge_into(
    conn: &Connection,
    from: &Key,
    into: &Key,
    acted_by: Option<&Pen>,
) -> Result<MergeInto> {
    let from = Key::slug(from.as_str());
    let into = Key::slug(into.as_str());
    crate::store::may_write(conn, &from, acted_by)?;
    crate::store::may_write(conn, &into, acted_by)?;
    crate::store::guard_protected_lease(conn, &from, acted_by)?;
    crate::store::guard_protected_lease(conn, &into, acted_by)?;
    if from == into {
        return Err(Error::Config(
            "a memory cannot be merged into itself".into(),
        ));
    }
    let rowid = |key: &Key| -> Result<i64> {
        conn.query_row(
            "SELECT id FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(key.to_string()))
    };
    let from_id = rowid(&from)?;
    let into_id = rowid(&into)?;
    let (from_body, from_keep): (String, Option<String>) = conn.query_row(
        "SELECT body, keep_until FROM memory WHERE id = ?1",
        params![from_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (into_title, into_body, into_keep): (String, String, Option<String>) = conn.query_row(
        "SELECT title, body, keep_until FROM memory WHERE id = ?1",
        params![into_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let integrated = missing_lines(&from_body, &into_body);
    let mut into_after = into_body.clone();

    let tx = conn.unchecked_transaction()?;
    if !integrated.is_empty() {
        let body = strip_active(&format!(
            "{}\n{}",
            into_body.trim_end(),
            integrated.join("\n")
        ));
        into_after = body.clone();
        let keep_until = crate::store::clock::earlier(from_keep.as_deref(), into_keep.as_deref());
        crate::store::version::snapshot(
            &tx,
            Kind::Memory,
            into_id,
            &into,
            Some(&format!("merge from {from}")),
        )?;
        tx.execute(
            "UPDATE memory
                SET body = ?2, keep_until = ?3, edited_by = COALESCE(?4, edited_by),
                    updated = datetime('now')
              WHERE id = ?1",
            params![into_id, body, keep_until, acted_by],
        )?;
        let doc = projection::embed_document(&into, &into_title, &body);
        crate::store::encode::enqueue(
            &tx,
            &Kind::Memory.keyslug(&into),
            &doc,
            crate::store::encode::PRIORITY_LIVE,
        )?;
    }
    remap_merge_edges(&tx, from_id, into_id)?;
    crate::store::version::snapshot(
        &tx,
        Kind::Memory,
        from_id,
        &from,
        Some(&format!("merge into {into}")),
    )?;
    tx.execute("DELETE FROM memory WHERE id = ?1", params![from_id])?;
    crate::index::vec::delete_chunks(&tx, from_id)?;
    crate::store::encode::forget(&tx, &Kind::Memory.keyslug(&from))?;
    let detail = serde_json::json!({
        "action": "merge",
        "integrated": integrated.len(),
        "bodies": 0,
        "before": {
            "from": crate::store::consolidator::sizes(&from_body),
            "into": crate::store::consolidator::sizes(&into_body),
        },
        "after": {
            "into": crate::store::consolidator::sizes(&into_after),
        },
        "before_chars": from_body.chars().count() + into_body.chars().count(),
        "after_chars": into_after.chars().count(),
        "outcome": "ok",
    });
    crate::store::consolidator::record_rewrite_decision(
        &tx,
        &format!(
            "merge: integrated {} line(s), rewrote 0 body/bodies",
            integrated.len()
        ),
        &detail,
        acted_by,
    )?;
    tx.commit()?;

    Ok(MergeInto {
        from,
        into,
        bodies: 0,
        integrated,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct FoldOutcome {
    pub into: Key,
    pub from: Key,
    pub integrated: Vec<String>,
    pub changed: bool,
}

pub fn fold_into(
    conn: &Connection,
    from: &Key,
    into: &Key,
    acted_by: Option<&Pen>,
) -> Result<FoldOutcome> {
    let from = Key::slug(from.as_str());
    let into = Key::slug(into.as_str());
    if from == into {
        return Err(Error::Config(
            "a memory cannot be folded into itself".into(),
        ));
    }
    let Some(actor) = acted_by else {
        return Err(Error::Forbidden(
            "a fold must name the pen doing it: appending to a row is a write, and an append \
             nobody is named for is indistinguishable from a mistake"
                .into(),
        ));
    };

    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;

    let body_of = |key: &Key| -> Result<(String, Option<String>)> {
        tx.query_row(
            "SELECT body, keep_until FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![key],
            |r| -> rusqlite::Result<(String, Option<String>)> { Ok((r.get(0)?, r.get(1)?)) },
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(key.to_string()))
    };
    let (into_id, into_title, into_body, into_keep) = tx
        .query_row(
            "SELECT id, title, body, keep_until FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![into],
            |r| -> rusqlite::Result<(i64, String, String, Option<String>)> {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            },
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(into.to_string()))?;
    let (from_body, from_keep) = body_of(&from)?;
    crate::store::guard_protected_lease(&tx, &into, Some(actor))?;

    let integrated = missing_lines(&from_body, &into_body);
    if integrated.is_empty() {
        return Ok(FoldOutcome {
            into,
            from,
            integrated,
            changed: false,
        });
    }

    let body = strip_active(&format!(
        "{}\n{}",
        into_body.trim_end(),
        integrated.join("\n")
    ));
    crate::store::version::snapshot(
        &tx,
        Kind::Memory,
        into_id,
        &into,
        Some(&format!("fold from {from}")),
    )?;
    let keep_until = crate::store::clock::earlier(from_keep.as_deref(), into_keep.as_deref());
    tx.execute(
        "UPDATE memory SET body = ?2, edited_by = ?3, keep_until = ?4, updated = datetime('now') WHERE id = ?1",
        params![into_id, body, acted_by, keep_until],
    )?;
    let doc = projection::embed_document(&into, &into_title, &body);
    crate::store::encode::enqueue(
        &tx,
        &Kind::Memory.keyslug(&into),
        &doc,
        crate::store::encode::PRIORITY_LIVE,
    )?;
    tx.execute(
        "INSERT INTO memory_fold (keeper_id, absorbed_key, actor) VALUES (?1, ?2, ?3)",
        params![into_id, from, acted_by],
    )?;
    let detail = serde_json::json!({
        "action": "grow",
        "integrated": integrated.len(),
        "before": {
            "into": crate::store::consolidator::sizes(&into_body),
        },
        "after": {
            "into": crate::store::consolidator::sizes(&body),
        },
        "before_chars": into_body.chars().count(),
        "after_chars": body.chars().count(),
        "outcome": "ok",
    });
    crate::store::consolidator::record_rewrite_decision(
        &tx,
        &format!("fold: integrated {} line(s)", integrated.len()),
        &detail,
        Some(actor),
    )?;
    tx.commit()?;
    Ok(FoldOutcome {
        into,
        from,
        integrated,
        changed: true,
    })
}

pub use super::rename::{RenameOutcome, rename, rename_by};

#[cfg(test)]
mod tests;
