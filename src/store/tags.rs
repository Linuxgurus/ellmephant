use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::{Audience, Pen};
use crate::store::audience::ReportScope;
use crate::store::codec;

pub fn normalize(raw: &str) -> Option<String> {
    let t = raw
        .trim()
        .to_lowercase()
        .replace(char::is_whitespace, "-")
        .replace(',', "-");
    let t = t.trim_matches('-');
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

pub fn encode(tags: &[String]) -> String {
    let mut tags: Vec<String> = tags.iter().filter_map(|t| normalize(t)).collect();
    tags.sort();
    tags.dedup();
    tags.join(",")
}

pub fn decode(raw: &str) -> Vec<String> {
    codec::split(raw)
}

pub fn keys_with(
    conn: &Connection,
    tag: &str,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<(String, String)>> {
    let Some(want) = normalize(tag) else {
        return Ok(Vec::new());
    };
    let scope = reader.scope();
    let rows = scope.rows(
        conn,
        "SELECT key, title, tags FROM memory WHERE {pred} ORDER BY key",
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    let mut out = Vec::new();
    for (key, title, tags) in rows {
        if decode(&tags).iter().any(|t| t == &want) {
            out.push((key, title));
        }
    }
    Ok(out)
}

pub fn list(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<(String, i64)>> {
    let scope = reader.scope();
    let rows = scope.rows(conn, "SELECT tags FROM memory WHERE {pred}", |r| {
        r.get::<_, String>(0)
    })?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for row in rows {
        for tag in decode(&row) {
            *counts.entry(tag).or_default() += 1;
        }
    }
    Ok(counts.into_iter().collect())
}

/// Tags that look like a collision but are a known FALSE FRIEND — never merged and reported
/// separately by the collision finder rather than silently raised or hidden.
pub const FALSE_FRIENDS: [(&str, &str); 1] = [("todo", "todos")];

pub fn is_false_friend(a: &str, b: &str) -> bool {
    let (a, b) = (
        normalize(a).unwrap_or_default(),
        normalize(b).unwrap_or_default(),
    );
    FALSE_FRIENDS
        .iter()
        .any(|(x, y)| (a == *x && b == *y) || (a == *y && b == *x))
}

/// Visible rows as `(key, decoded tags)`, through the caller's Reader. Keys are sorted.
pub fn visible_assignments(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Vec<(String, Vec<String>)>> {
    let scope = reader.scope();
    let rows = scope.rows(
        conn,
        "SELECT key, tags FROM memory WHERE {pred} ORDER BY key",
        |r| {
            let key: String = r.get(0)?;
            let raw: String = r.get(1)?;
            Ok((key, decode(&raw)))
        },
    )?;
    Ok(rows)
}

#[derive(Debug, Clone, Serialize)]
pub struct CollisionPair {
    pub a: String,
    pub b: String,
    pub rule: &'static str,
    pub a_count: usize,
    pub b_count: usize,
    pub a_keys: Vec<String>,
    pub b_keys: Vec<String>,
    /// Keys whose row carries BOTH tags (double-tagging is its own class below).
    pub double_tagged: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoubleTagged {
    pub tags: [String; 2],
    pub rule: &'static str,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FalseFriend {
    pub a: String,
    pub b: String,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Collisions {
    pub scope: &'static str,
    pub scope_note: &'static str,
    pub scope_info: ReportScope,
    pub total_tags: usize,
    pub pairs: Vec<CollisionPair>,
    /// A real double-tagging bug, reported as its own class — never hidden by a merge.
    pub double_tagged: Vec<DoubleTagged>,
    pub excluded: Vec<FalseFriend>,
}

fn plural_of(one: &str, many: &str) -> bool {
    let one = one.trim();
    let many = many.trim();
    if one.is_empty() || many.is_empty() {
        return false;
    }
    let simple = many == format!("{one}s");
    let ies = one
        .strip_suffix('y')
        .filter(|stem| !stem.is_empty())
        .is_some_and(|stem| many == format!("{stem}ies"));
    let es = (one.ends_with(['s', 'x', 'z']) || one.ends_with("ch") || one.ends_with("sh"))
        && many == format!("{one}es");
    simple || ies || es
}

fn is_plural_pair(a: &str, b: &str) -> bool {
    plural_of(a, b) || plural_of(b, a)
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a == b {
        return false;
    }
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    if a.len() == b.len() {
        return a.iter().zip(&b).filter(|(x, y)| x != y).count() == 1;
    }
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let mut i = 0;
    let mut j = 0;
    let mut edits = 0;
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            j += 1;
        }
    }
    edits + (long.len() - j) <= 1
}

fn collision_rule(a: &str, b: &str) -> Option<&'static str> {
    if a.eq_ignore_ascii_case(b) {
        return Some("case");
    }
    if is_plural_pair(&a.to_ascii_lowercase(), &b.to_ascii_lowercase()) {
        return Some("singular/plural");
    }
    if within_one_edit(&a.to_ascii_lowercase(), &b.to_ascii_lowercase()) {
        return Some("edit_distance_1");
    }
    None
}

/// Pure string work over visible tags: case, singular/plural (`s`/`es`/`ies`), or edit distance
/// ≤ 1. No judgement, no semantic synonyms; `todo`/`todos` is an explicit false-friend exclusion,
/// and double-tagging is reported as its own class rather than hidden by a merge.
pub fn collisions(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
) -> Result<Collisions> {
    let scope = crate::store::audience::Scope::all_live();
    let rows = scope.rows(
        conn,
        "SELECT key, tags, audience FROM memory WHERE {pred} ORDER BY key",
        |r| {
            let key: String = r.get(0)?;
            let raw: String = r.get(1)?;
            let audience: Audience = r.get(2)?;
            Ok((key, decode(&raw), audience))
        },
    )?;
    let mut visible_rows = 0i64;
    let mut visible_tags: BTreeSet<String> = BTreeSet::new();
    let mut by_tag: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut audiences: BTreeMap<String, Audience> = BTreeMap::new();
    for (key, tags, audience) in rows {
        if reader.sees(&audience) {
            visible_rows += 1;
            visible_tags.extend(tags.iter().cloned());
        }
        for tag in tags {
            by_tag.entry(tag).or_default().insert(key.clone());
        }
        audiences.insert(key, audience);
    }
    let tags: Vec<String> = by_tag.keys().cloned().collect();
    let total_tags = visible_tags.len();
    let sees = |keys: &[String]| {
        keys.iter()
            .all(|k| audiences.get(k).is_some_and(|a| reader.sees(a)))
    };
    let mut pairs = Vec::new();
    let mut double_tagged = Vec::new();
    let mut excluded = Vec::new();
    for i in 0..tags.len() {
        for j in (i + 1)..tags.len() {
            let a = &tags[i];
            let b = &tags[j];
            let Some(rule) = collision_rule(a, b) else {
                continue;
            };
            let a_set = &by_tag[a];
            let b_set = &by_tag[b];
            let both: Vec<String> = a_set.intersection(b_set).cloned().collect();
            let inputs: Vec<String> = a_set.union(b_set).cloned().collect();
            if is_false_friend(a, b) {
                if sees(&inputs) {
                    excluded.push(FalseFriend {
                        a: a.clone(),
                        b: b.clone(),
                        reason: "false friend: a state word vs the open-work convention; never merged",
                    });
                }
            } else if sees(&inputs) {
                pairs.push(CollisionPair {
                    a: a.clone(),
                    b: b.clone(),
                    rule,
                    a_count: a_set.len(),
                    b_count: b_set.len(),
                    a_keys: a_set.iter().cloned().collect(),
                    b_keys: b_set.iter().cloned().collect(),
                    double_tagged: both.clone(),
                });
            }
            if !both.is_empty() && sees(&both) {
                double_tagged.push(DoubleTagged {
                    tags: [a.clone(), b.clone()],
                    rule,
                    keys: both,
                });
            }
        }
    }
    Ok(Collisions {
        scope: "visible",
        scope_note: "Counts and keys are VISIBLE-scoped through the caller's Reader; the \
predicates are pure string rules.",
        scope_info: ReportScope::with_rows(reader, visible_rows),
        total_tags,
        pairs,
        double_tagged,
        excluded,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeRow {
    pub key: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RefusedRow {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeReport {
    pub from: String,
    pub to: String,
    pub dry_run: bool,
    pub changed: Vec<MergeRow>,
    pub refused: Vec<RefusedRow>,
}

fn has_tag(tags: &[String], want: &str) -> bool {
    tags.iter().filter_map(|t| normalize(t)).any(|t| t == want)
}

fn has_protected(tags: &[String]) -> bool {
    tags.iter()
        .any(|t| normalize(t).is_some_and(|n| n == crate::store::PROTECTED))
}

fn owner_name(conn: &Connection, key: &str) -> Result<Option<String>> {
    let owner: Option<Option<String>> = conn
        .query_row(
            "SELECT (SELECT name FROM pen WHERE id = memory.owner) FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(owner.flatten())
}

/// Merge one tag into another across the visible rows that carry `from`, in ONE transaction.
///
/// `dry_run: true` only reports what would change. Refusals are explicit per row (naming the
/// owner): a row the proven pen may not write, a protected row without the live lease, and a row
/// carrying BOTH tags — double-tagging is a bug to report, not one for a merge to hide.
pub fn merge_tags(
    conn: &Connection,
    reader: &crate::store::audience::Reader,
    proven: &Pen,
    from: &str,
    to: &str,
    dry_run: bool,
) -> Result<MergeReport> {
    let from = normalize(from)
        .ok_or_else(|| Error::Invalid("`from` must be a non-empty tag".to_string()))?;
    let to =
        normalize(to).ok_or_else(|| Error::Invalid("`to` must be a non-empty tag".to_string()))?;
    if from == to {
        return Err(Error::Invalid(
            "`from` and `to` normalize to the same tag; nothing to merge".into(),
        ));
    }
    if is_false_friend(&from, &to) {
        return Err(Error::Invalid(format!(
            "`{from}` / `{to}` is a known false friend (state word vs the open-work convention) \
             and is never merged"
        )));
    }

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let rows = visible_assignments(&tx, reader)?;
    let mut changed = Vec::new();
    let mut refused = Vec::new();
    for (key, before) in rows {
        if !has_tag(&before, &from) {
            continue;
        }
        if has_tag(&before, &to) {
            refused.push(RefusedRow {
                owner: owner_name(&tx, &key)?,
                reason:
                    "both tags sit on one row (double-tagging) — fix the row explicitly; a merge \
                         will not hide it"
                        .to_string(),
                key,
            });
            continue;
        }
        if let Err(e) = crate::store::may_write(&tx, &key, Some(proven)) {
            refused.push(RefusedRow {
                owner: owner_name(&tx, &key)?,
                reason: e.to_string(),
                key,
            });
            continue;
        }
        let mut next: Vec<String> = before
            .iter()
            .filter(|t| normalize(t).as_deref() != Some(from.as_str()))
            .cloned()
            .collect();
        next.push(to.clone());
        let after = decode(&encode(&next));
        if has_protected(&before) || has_protected(&after) {
            let patch = crate::store::Patch {
                tags: Some(after.clone()),
                ..Default::default()
            };
            if let Err(e) = crate::store::guard_protected(&tx, &key, &before, &patch, Some(proven))
            {
                refused.push(RefusedRow {
                    owner: owner_name(&tx, &key)?,
                    reason: e.to_string(),
                    key,
                });
                continue;
            }
        }
        if !dry_run {
            tx.execute(
                "UPDATE memory
                    SET tags = ?2, updated = datetime('now'), edited_by = ?3
                  WHERE key = ?1",
                params![key, encode(&after), proven.as_str()],
            )?;
        }
        changed.push(MergeRow { key, before, after });
    }
    if !dry_run {
        tx.commit()?;
    }
    Ok(MergeReport {
        from,
        to,
        dry_run,
        changed,
        refused,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_case_and_space() {
        assert_eq!(normalize("  Rust Lang ").as_deref(), Some("rust-lang"));
        assert_eq!(normalize("a  b").as_deref(), Some("a--b"));
    }

    #[test]
    fn drops_empties() {
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize("--"), None);
    }

    #[test]
    fn commas_cannot_break_the_stored_list() {
        assert_eq!(normalize("a,b").as_deref(), Some("a-b"));
    }

    #[test]
    fn encode_sorts_and_dedupes_then_decode_round_trips() {
        let raw = vec!["K8s".to_string(), "infra".to_string(), "k8s".to_string()];
        assert_eq!(encode(&raw), "infra,k8s");
        assert_eq!(
            decode("infra,k8s"),
            vec!["infra".to_string(), "k8s".to_string()]
        );
        assert!(decode("").is_empty());
    }
}
