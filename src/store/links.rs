use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::embed::projection;
use crate::error::{Error, Result};
use crate::index;
use crate::names::{Audience, Key, Pen};
use crate::store::audience::ReportScope;

static LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[((?:prj:)?[a-z0-9-]+)\]\]").expect("link regex is valid"));

fn spans(s: &str) -> Vec<(bool, &str)> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Memory,
    Project,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Memory => "memory",
            Kind::Project => "project",
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        if raw == Kind::Project.as_str() {
            Kind::Project
        } else {
            Kind::Memory
        }
    }

    pub fn keyslug(self, key: &str) -> String {
        format!("{}:{}", self.as_str(), key)
    }

    pub fn from_keyslug(slug: &str) -> Option<(Kind, &str)> {
        let (kind, key) = slug.split_once(':')?;
        if key.is_empty() {
            return None;
        }
        let kind = match kind {
            "memory" => Kind::Memory,
            "project" => Kind::Project,
            _ => return None,
        };
        Some((kind, key))
    }

    pub fn is_embeddable(self) -> bool {
        match self {
            Kind::Memory => true,
            Kind::Project => false,
        }
    }
}

pub use super::rel::Rel;

pub const PROJECT_MARKER: &str = "prj:";

pub fn parse_target(token: &str) -> (Kind, String) {
    match token.strip_prefix(PROJECT_MARKER) {
        Some(key) => (Kind::Project, key.to_string()),
        None => (Kind::Memory, token.to_string()),
    }
}

pub fn extract_links(body: &str) -> Vec<(Kind, String)> {
    let mut seen = Vec::new();
    for (is_code, segment) in spans(body) {
        if is_code {
            continue;
        }
        for cap in LINK_RE.captures_iter(segment) {
            let target = parse_target(&cap[1]);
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

/// Rewrite prose `[[from]]` tokens to `[[to]]`, leaving code spans, other links and every
/// unparseable shape byte-for-byte alone. Returns the body and whether anything changed.
///
/// This is the one rewrite a body may have: SQL `replace()` cannot see backticks, so a token
/// inside a code span is inert prose and must survive a rename or merge untouched.
pub fn rewrite_links(body: &str, from: &str, to: &str) -> (String, bool) {
    let mut changed = false;
    let rewritten = spans(body)
        .into_iter()
        .map(|(is_code, segment)| {
            if is_code {
                segment.to_string()
            } else {
                LINK_RE
                    .replace_all(segment, |caps: &regex::Captures| {
                        let (kind, key) = parse_target(&caps[1]);
                        if kind == Kind::Memory && key == from {
                            changed = true;
                            format!("[[{to}]]")
                        } else {
                            caps[0].to_string()
                        }
                    })
                    .into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`");
    (rewritten, changed)
}

/// Update every stored body that carries `from` in prose. `skip` is the row a merge is about to
/// delete. Each rewritten row is snapshotted first, with `note` naming the cause: a rewrite is a
/// document change, and the store does not destroy a body without a copy.
pub(in crate::store) fn rewrite_bodies(
    conn: &Connection,
    from: &str,
    to: &str,
    skip: Option<i64>,
    note: &str,
) -> Result<usize> {
    let mut stmt = conn.prepare("SELECT id, key, body FROM memory ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let mut bodies = 0;
    for row in rows {
        let (id, key, body): (i64, String, String) = row?;
        if Some(id) == skip {
            continue;
        }
        let (next, changed) = rewrite_links(&body, from, to);
        if changed {
            crate::store::version::snapshot(conn, id, &key, Some(note))?;
            conn.execute(
                "UPDATE memory SET body = ?2, updated = datetime('now') WHERE id = ?1",
                params![id, next],
            )?;
            bodies += 1;
        }
    }
    Ok(bodies)
}

#[derive(Debug, Clone, Serialize)]
pub struct Dangling {
    pub to_key: String,
    pub to_type: Kind,
    pub from_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DanglingEdge {
    pub from_key: String,
    pub to_key: String,
    pub to_type: Kind,
    pub rel: Rel,
}

pub fn group_dangling(rows: Vec<(String, Kind, String)>) -> Result<Vec<Dangling>> {
    let mut out: Vec<Dangling> = Vec::new();
    for (to_key, to_type, from_key) in rows {
        match out.last_mut() {
            Some(group) if group.to_key == to_key && group.to_type == to_type => {
                group.from_keys.push(from_key);
            }
            _ => out.push(Dangling {
                to_key,
                to_type,
                from_keys: vec![from_key],
            }),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct Audit {
    pub scope_info: ReportScope,
    /// Edges whose target genuinely does not exist. Visible to every reader that can see the
    /// referrer, because a broken link is the one thing the referrer can repair itself.
    pub dangling: Vec<DanglingEdge>,
    /// Edges whose target exists but whose audience is narrower than the referrer's: a public
    /// body pointing at a private key. Neither dangling (the target is there) nor healthy (most
    /// readers cannot follow it), so it is its own state rather than a lie in either list.
    ///
    /// `Some` only for a maintenance reader. `None` is not "none exist" — it is "this reader is
    /// not shown the class at all", which is the same absence every other surface keeps.
    pub withheld: Option<Vec<DanglingEdge>>,
}

impl Audit {
    pub fn targets(&self) -> usize {
        dangling_targets(&self.dangling)
    }
}

type DanglingRow = (String, Kind, Rel, String);

pub fn dangling(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<Dangling>> {
    let rows = dangling_rows(conn, reader)?
        .into_iter()
        .map(|(to_key, to_type, _, from_key)| (to_key, to_type, from_key))
        .collect();
    group_dangling(rows)
}

pub fn dangling_edges(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<DanglingEdge>> {
    Ok(edges(dangling_rows(conn, reader)?))
}

/// Every broken edge visible to this reader, and the cross-audience edges that a per-reader
/// audit must keep out of both lists (shown only to a maintenance reader).
pub fn audit(conn: &Connection, reader: &crate::store::audience::Reader) -> Result<Audit> {
    let withheld = if reader.is_maintenance() {
        Some(edges(withheld_rows(conn)?))
    } else {
        None
    };
    Ok(Audit {
        scope_info: ReportScope::of(conn, reader)?,
        dangling: edges(dangling_rows(conn, reader)?),
        withheld,
    })
}

fn edges(rows: Vec<DanglingRow>) -> Vec<DanglingEdge> {
    rows.into_iter()
        .map(|(to_key, to_type, rel, from_key)| DanglingEdge {
            from_key,
            to_key,
            to_type,
            rel,
        })
        .collect()
}

pub fn dangling_targets(edges: &[DanglingEdge]) -> usize {
    let mut targets: Vec<(&str, Kind)> = edges
        .iter()
        .map(|e| (e.to_key.as_str(), e.to_type))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    targets.len()
}

/// Broken edges whose referrer this reader may see. The target's existence is read from truth (a
/// key that is not in `memory`), never from the reader's scope: a private target still resolves,
/// so it is not reported as missing to anyone.
fn dangling_rows(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<DanglingRow>> {
    let scope = crate::store::audience::Scope::all_live();
    let rows = scope.rows(
        conn,
        "SELECT l.to_key, l.to_type, l.rel, m.key, m.audience FROM memory_link l
           JOIN memory m ON m.id = l.from_id
          WHERE ((l.to_type = 'memory'  AND l.to_key NOT IN (SELECT key FROM memory))
              OR (l.to_type = 'project' AND l.to_key NOT IN (SELECT key FROM project)))
            AND ({pred})
          ORDER BY l.to_key, m.key, l.rel",
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                Kind::from_stored(&r.get::<_, String>(1)?),
                Rel::from_stored(&r.get::<_, String>(2)?),
                r.get::<_, String>(3)?,
                r.get::<_, Audience>(4)?,
            ))
        },
    )?;
    Ok(rows
        .into_iter()
        .filter(|(_, _, _, _, audience)| reader.sees(audience))
        .map(|(to_key, to_type, rel, from_key, _)| (to_key, to_type, rel, from_key))
        .collect())
}

/// Edges that cross a narrower audience than the referrer's. Today that is exactly "a public body
/// names a key that is not public": the allusion rule says the referrer's audience must be a
/// subset of the target's, and this is the direction that breaks it. Projects carry no audience in
/// this schema, so only memory targets can be withheld.
fn withheld_rows(conn: &Connection) -> Result<Vec<DanglingRow>> {
    let mut stmt = conn.prepare(
        "SELECT l.to_key, l.to_type, l.rel, m.key FROM memory_link l
           JOIN memory m ON m.id = l.from_id
           JOIN memory t ON t.key = l.to_key
          WHERE l.to_type = 'memory'
            AND m.audience = 'public'
            AND t.audience <> 'public'
          ORDER BY l.to_key, m.key, l.rel",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Kind::from_stored(&r.get::<_, String>(1)?),
            Rel::from_stored(&r.get::<_, String>(2)?),
            r.get::<_, String>(3)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn reparse(conn: &Connection) -> Result<usize> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, key, body FROM memory ORDER BY id")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let tx = conn.unchecked_transaction()?;
    for (id, key, body) in &rows {
        crate::store::write_links(&tx, *id, key, body)?;
    }
    tx.commit()?;
    Ok(rows.len())
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeInto {
    pub from: Key,
    pub into: Key,
    pub bodies: usize,
    pub preloads: usize,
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
        let body = format!("{}\n{}", into_body.trim_end(), integrated.join("\n"));
        into_after = body.clone();
        let keep_until = crate::store::clock::earlier(from_keep.as_deref(), into_keep.as_deref());
        crate::store::version::snapshot(&tx, into_id, &into, Some(&format!("merge from {from}")))?;
        tx.execute(
            "UPDATE memory
                SET body = ?2, keep_until = ?3, edited_by = COALESCE(?4, edited_by),
                    updated = datetime('now')
              WHERE id = ?1",
            params![into_id, body, keep_until, acted_by],
        )?;
        crate::store::write_links(&tx, into_id, &into, &body)?;
        let doc = projection::embed_document(&into, &into_title, &body);
        crate::store::encode::enqueue(
            &tx,
            &Kind::Memory.keyslug(&into),
            &doc,
            crate::store::encode::PRIORITY_LIVE,
        )?;
    }
    let bodies = rewrite_bodies(
        &tx,
        &from,
        &into,
        Some(from_id),
        &format!("merge from {from}"),
    )?;
    tx.execute(
        "UPDATE OR REPLACE memory_link SET to_key = ?2
          WHERE to_key = ?1 AND to_type = 'memory'",
        params![from, into],
    )?;
    tx.execute(
        "DELETE FROM memory_link
          WHERE to_type = 'memory'
            AND to_key = (SELECT key FROM memory WHERE id = memory_link.from_id)",
        [],
    )?;
    let preloads = crate::store::project::repoint_preload(&tx, &from, &into)?;
    crate::store::version::snapshot(&tx, from_id, &from, Some(&format!("merge into {into}")))?;
    tx.execute("DELETE FROM memory WHERE id = ?1", params![from_id])?;
    index::vec::delete(&tx, from_id)?;
    crate::store::encode::forget(&tx, &Kind::Memory.keyslug(&from))?;
    let detail = serde_json::json!({
        "action": "merge",
        "integrated": integrated.len(),
        "bodies": bodies,
        "preloads": preloads,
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
            "merge: integrated {} line(s), rewrote {} body/bodies",
            integrated.len(),
            bodies
        ),
        &detail,
        acted_by,
    )?;
    tx.commit()?;

    Ok(MergeInto {
        from,
        into,
        bodies,
        preloads,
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

    let body_of = |key: &Key| -> Result<(String, Audience, Option<String>)> {
        tx.query_row(
            "SELECT body, audience, keep_until FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![key],
            |r| -> rusqlite::Result<(String, Audience, Option<String>)> {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            },
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(key.to_string()))
    };
    let (into_id, into_title, into_body, into_audience, into_keep) = tx
        .query_row(
            "SELECT id, title, body, audience, keep_until FROM memory
              WHERE key = ?1 AND (keep_until IS NULL OR keep_until > datetime('now'))",
            params![into],
            |r| -> rusqlite::Result<(i64, String, String, Audience, Option<String>)> {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            },
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(into.to_string()))?;
    let (from_body, from_audience, from_keep) = body_of(&from)?;

    if !crate::store::may_read_audience(&tx, actor, &from_audience)? {
        return Err(Error::Forbidden(format!(
            "cannot fold `{from}`: its audience does not include the pen doing it. Folding copies \
             prose, and copying is reading."
        )));
    }
    if !crate::store::may_read_audience(&tx, actor, &into_audience)? {
        return Err(Error::Forbidden(format!(
            "cannot fold into `{into}`: its audience does not include the pen doing it. A row you \
             cannot read is not a row you may append to."
        )));
    }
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

    crate::store::version::snapshot(&tx, into_id, &into, Some(&format!("fold from {from}")))?;
    let body = format!("{}\n{}", into_body.trim_end(), integrated.join("\n"));
    let keep_until = crate::store::clock::earlier(from_keep.as_deref(), into_keep.as_deref());
    tx.execute(
        "UPDATE memory SET body = ?2, edited_by = ?3, keep_until = ?4, updated = datetime('now') WHERE id = ?1",
        params![into_id, body, acted_by, keep_until],
    )?;
    crate::store::write_links(&tx, into_id, &into, &body)?;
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

#[derive(Debug, Serialize)]
pub struct Backlink {
    pub key: String,
    pub title: String,
}

pub fn backlinks(
    conn: &Connection,
    key: &str,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<Backlink>> {
    let resolver = crate::store::visibility::AudienceResolver::new(reader);
    let now = crate::store::clock::now(conn)?;
    if let Some(row) = resolver.row(conn, key)?
        && !resolver.sees(&row, &now)
    {
        return Ok(Vec::new());
    }
    let scope = reader.scope();
    let rows = scope.query(
        conn,
        "SELECT m.key, m.title FROM memory_link l JOIN memory m ON m.id = l.from_id
          WHERE l.to_key = ? AND l.to_type = 'memory' AND ({pred}) ORDER BY m.key",
        &[rusqlite::types::Value::Text(key.to_string())],
        |r| {
            Ok(Backlink {
                key: r.get(0)?,
                title: r.get(1)?,
            })
        },
    )?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_links_touches_prose_and_leaves_inert_shapes_alone() {
        let (out, changed) = rewrite_links("see [[from]] and `[[from]]`", "from", "to");
        assert!(changed);
        assert_eq!(out, "see [[to]] and `[[from]]`");

        let (out, changed) = rewrite_links("only `[[from]]` here", "from", "to");
        assert!(!changed, "a code-span token is not an edge");
        assert_eq!(out, "only `[[from]]` here");

        let (out, changed) = rewrite_links("[[other]] and [[from|alias]]", "from", "to");
        assert!(
            !changed,
            "a different key and an unparseable shape stay verbatim"
        );
        assert_eq!(out, "[[other]] and [[from|alias]]");

        let (out, changed) = rewrite_links("a `code` b", "from", "to");
        assert!(!changed);
        assert_eq!(out, "a `code` b", "backticks are re-emitted exactly");
    }

    #[test]
    fn finds_and_dedupes_in_order() {
        let body = "see [[b]] then [[a]] and [[b]] again";
        assert_eq!(
            extract_links(body),
            vec![
                (Kind::Memory, "b".to_string()),
                (Kind::Memory, "a".to_string())
            ]
        );
    }

    #[test]
    fn the_project_marker_is_what_types_a_target() {
        assert_eq!(
            extract_links("[[sessions]] and [[prj:sessions]]"),
            vec![
                (Kind::Memory, "sessions".to_string()),
                (Kind::Project, "sessions".to_string())
            ]
        );
        assert_eq!(
            extract_links("[[prj-foo]]"),
            vec![(Kind::Memory, "prj-foo".to_string())]
        );
    }

    #[test]
    fn ignores_bad_keys() {
        assert!(
            extract_links("[[Upper Case]] [[has_underscore]] [[ok-2]]")
                .contains(&(Kind::Memory, "ok-2".to_string()))
        );
        assert_eq!(extract_links("[[has_underscore]]"), Vec::new());
        assert_eq!(
            extract_links("[[mem:x]]"),
            Vec::new(),
            "only `prj:` is a marker; `mem:` is not a token at all"
        );
    }

    #[test]
    fn a_backtick_code_span_escapes_a_token() {
        assert_eq!(
            extract_links("write `[[key]]` to link, like [[real]]"),
            vec![(Kind::Memory, "real".to_string())],
            "only the prose token is a reference"
        );
        assert!(extract_links("oops `[[a]]").is_empty());
    }

    #[test]
    fn strip_links_keeps_code_spans_verbatim() {
        assert_eq!(strip_links("a `b` c"), "a `b` c", "backticks re-emitted");
        assert_eq!(
            strip_links("see [[x]] and `[[y]]`"),
            "see  and `[[y]]`",
            "the prose token is stripped, the code token kept"
        );
    }

    #[test]
    fn no_links_is_empty() {
        assert!(extract_links("plain text").is_empty());
    }

    #[test]
    fn backlinks_wire_is_positional_with_a_cols_header() {
        let rows = vec![
            Backlink {
                key: "a".into(),
                title: "A".into(),
            },
            Backlink {
                key: "b".into(),
                title: "B".into(),
            },
        ];
        let wire = crate::wire::links::backlinks_to_wire_json(&rows).unwrap();
        let v: serde_json::Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(v["cols"], serde_json::json!(["key", "title"]));
        assert_eq!(v["backlinks"][0], serde_json::json!(["a", "A"]));
        assert!(!wire.contains("\"key\":"), "no per-row keys: {wire}");
        assert_eq!(wire.lines().count(), 4, "scannable rows: {wire}");
    }
}
