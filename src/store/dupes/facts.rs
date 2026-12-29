use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use super::signals::PairSignals;
use super::{Class, DUPLICATE_OVERLAP};
use crate::error::{Error, Result};

// ── Facts: one row, loaded once, keyed by slug ────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Marker {
    Day,
    Clock,
}

/// The facts about ONE row every decision is allowed to read. Nothing below this point queries the
/// database: `judge` and `keeper` are pure functions over these facts.
#[derive(Debug, Clone)]
pub(super) struct RowFacts {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) body: String,
    text: String,
    rev: Option<(u32, String)>,
    capture: bool,
    addressed: bool,
    pr_key: bool,
    marker: Option<Marker>,
    updated: String,
    edges: i64,
    linked: HashSet<String>,
    visits: i64,
    created: String,
}

impl RowFacts {
    fn artifact(&self) -> bool {
        self.capture && (self.addressed || self.pr_key)
    }

    fn cites(&self, other: &str) -> bool {
        self.linked.contains(other) || self.text.contains(&format!("[[{other}]]"))
    }

    #[cfg(test)]
    fn synthetic(key: &str, body: &str) -> Self {
        facts_from(
            key.to_string(),
            String::new(),
            body.to_string(),
            String::new(),
            String::new(),
            0,
            0,
        )
    }
}

pub(super) fn facts_from(
    key: String,
    title: String,
    body: String,
    updated: String,
    created: String,
    visits: i64,
    edges: i64,
) -> RowFacts {
    let text = format!("{title}\n{body}");
    let rev = revision_rank(&text);
    let capture = is_capture(&body);
    let addressed = is_addressed(&body);
    let pr_key = is_pr_key(&key);
    let marker = key_marker(&key);
    RowFacts {
        key,
        title,
        body,
        text,
        rev,
        capture,
        addressed,
        pr_key,
        marker,
        updated,
        edges,
        linked: HashSet::new(),
        visits,
        created,
    }
}

pub(super) fn load_facts(conn: &Connection) -> Result<HashMap<i64, RowFacts>> {
    let scope = crate::store::scope::Scope::all_live();
    let rows: Vec<(i64, RowFacts)> = scope.rows(
        conn,
        "SELECT m.id, m.key, m.title, m.body, m.updated, m.created, m.visits, \
                (SELECT count(DISTINCT CASE WHEN l.a_id = m.id THEN l.b_id ELSE l.a_id END) \
                   FROM memory_link l WHERE l.a_id = m.id OR l.b_id = m.id) AS edges \
           FROM memory m WHERE {pred}",
        |r| {
            let id: i64 = r.get(0)?;
            let key: String = r.get(1)?;
            let title: String = r.get(2)?;
            let body: String = r.get(3)?;
            let updated: String = r.get(4)?;
            let created: String = r.get(5)?;
            let visits: i64 = r.get(6)?;
            let edges: i64 = r.get(7)?;
            let facts = facts_from(key, title, body, updated, created, visits, edges);
            Ok((id, facts))
        },
    )?;
    let mut out = HashMap::new();
    for (id, mut facts) in rows {
        facts.linked = neighbours(conn, id)?;
        out.insert(id, facts);
    }
    Ok(out)
}

fn neighbours(conn: &Connection, id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(
        "SELECT n.key FROM memory_link l
           JOIN memory n ON n.id = CASE WHEN l.a_id = ?1 THEN l.b_id ELSE l.a_id END
          WHERE l.a_id = ?1 OR l.b_id = ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

pub(super) fn load_facts_for_keys(
    conn: &Connection,
    keys: &[String],
) -> Result<HashMap<String, RowFacts>> {
    let mut unique: Vec<&str> = keys.iter().map(String::as_str).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders = std::iter::repeat_n("?", unique.len())
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT m.key, m.title, m.body, m.updated, m.created, m.visits, \
                (SELECT count(DISTINCT CASE WHEN l.a_id = m.id THEN l.b_id ELSE l.a_id END) \
                   FROM memory_link l WHERE l.a_id = m.id OR l.b_id = m.id) AS edges \
           FROM memory m WHERE m.key IN ({placeholders})"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(unique.iter()), |r| {
            let key: String = r.get(0)?;
            let title: String = r.get(1)?;
            let body: String = r.get(2)?;
            let updated: String = r.get(3)?;
            let created: String = r.get(4)?;
            let visits: i64 = r.get(5)?;
            let edges: i64 = r.get(6)?;
            let facts = facts_from(key.clone(), title, body, updated, created, visits, edges);
            Ok((key, facts))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut out = rows;
    for (key, facts) in out.iter_mut() {
        if let Ok(id) = conn.query_row(
            "SELECT id FROM memory WHERE key = ?1",
            rusqlite::params![key],
            |r| r.get::<_, i64>(0),
        ) {
            facts.linked = neighbours(conn, id)?;
        }
    }
    Ok(out)
}

pub(super) fn fact<'a>(facts: &'a HashMap<String, RowFacts>, key: &str) -> Result<&'a RowFacts> {
    facts
        .get(key)
        .ok_or_else(|| Error::NotFound(key.to_string()))
}

// ── Pair view + declarative class table ──────────────────────────────────────────────────────

pub(super) struct PairView<'a> {
    pub(super) a: &'a RowFacts,
    pub(super) b: &'a RowFacts,
}

pub(super) fn ordered_view<'a>(
    facts: &'a HashMap<String, RowFacts>,
    key_a: &str,
    key_b: &str,
) -> Result<PairView<'a>> {
    let (lo, hi) = if key_a <= key_b {
        (key_a, key_b)
    } else {
        (key_b, key_a)
    };
    Ok(PairView {
        a: fact(facts, lo)?,
        b: fact(facts, hi)?,
    })
}

struct ClassRule {
    name: &'static str,
    why: &'static str,
    class: Class,
    matches: fn(&PairView<'_>, &PairSignals) -> bool,
}

const CLASS_TABLE: &[ClassRule] = &[
    ClassRule {
        name: "series",
        why: "both keys carry the same dated-series marker: each row is the only record of its day",
        class: Class::Series,
        matches: |v, _| matches!((v.a.marker, v.b.marker), (Some(a), Some(b)) if a == b),
    },
    ClassRule {
        name: "artifact",
        why: "verbatim capture(s): both are captures, or one is and the other repeats its content",
        class: Class::Artifact,
        matches: |v, _| {
            let (art_a, art_b) = (v.a.artifact(), v.b.artifact());
            (art_a && art_b) || (art_a != art_b && same_content(&v.a.body, &v.b.body))
        },
    },
    ClassRule {
        name: "contradiction",
        why: "same identifier with incompatible claims on a named field",
        class: Class::Contradiction,
        matches: |_, s| s.contradiction.is_some(),
    },
    ClassRule {
        name: "duplicate",
        why: "same content: exact, line-subset or token overlap >= 0.85",
        class: Class::Duplicate,
        matches: |v, _| same_content(&v.a.body, &v.b.body),
    },
];

#[cfg(test)]
pub(super) fn classify_view(view: &PairView<'_>) -> Class {
    let signals = super::signals::pair_signals(view);
    classify_view_with_signals(view, &signals)
}

pub(super) fn classify_view_with_signals(view: &PairView<'_>, signals: &PairSignals) -> Class {
    for rule in CLASS_TABLE {
        if (rule.matches)(view, signals) {
            return rule.class;
        }
        let _ = (rule.name, rule.why);
    }
    Class::Distinct
}

// ── Judgement table: the refusal gates before a duplicate may become a merge step ────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Verdict {
    Merge,
    Refuse(String),
    Supersede {
        /// `(delete, survivor)` when the revision evidence orders them; `None` when it names a
        /// supersession without telling which side is the superseded one.
        direction: Option<(String, String)>,
        reason: String,
    },
}

struct JudgementRule {
    name: &'static str,
    why: &'static str,
    judge: fn(&PairView<'_>) -> Option<Verdict>,
}

const JUDGEMENT_TABLE: &[JudgementRule] = &[
    JudgementRule {
        name: "supersession",
        why: "a revision marker or an explicit citation is a supersession, never a merge: delete \
              the superseded row and leave a pointer",
        judge: supersession_rule,
    },
    JudgementRule {
        name: "signals-disagree",
        why: "when `updated` and inbound references favour opposite rows, refuse and name both \
              instead of guessing a keeper",
        judge: signals_disagree_rule,
    },
];

pub(super) fn contradiction_reason(view: &PairView<'_>) -> Option<String> {
    let signals = super::signals::pair_signals(view);
    let c = signals.contradiction?;
    let (a, b) = (view.a, view.b);
    if a.updated != b.updated {
        let (older, older_val, newer, newer_val) = if a.updated < b.updated {
            (a, c.value_a, b, c.value_b)
        } else {
            (b, c.value_b, a, c.value_a)
        };
        return Some(format!(
            "a CONTRADICTION on `{}` for {}: {} claims {} ({}) but {} claims {} ({}). The later row ({}) supersedes; verify the newer measurement by re-running it, then delete the older row ({}) and leave a pointer — never merge a contradiction.",
            c.field,
            c.identifier,
            older.key,
            older_val,
            older.updated,
            newer.key,
            newer_val,
            newer.updated,
            newer.key,
            older.key
        ));
    }
    Some(format!(
        "a CONTRADICTION on `{}` for {}: {} claims {} and {} claims {}, both dated {}. Re-run BOTH measurements and delete the row that is wrong — never merge a contradiction.",
        c.field, c.identifier, a.key, c.value_a, b.key, c.value_b, a.updated
    ))
}

pub(super) fn judge(view: &PairView<'_>) -> Verdict {
    for rule in JUDGEMENT_TABLE {
        if let Some(verdict) = (rule.judge)(view) {
            let _ = (rule.name, rule.why);
            return verdict;
        }
    }
    Verdict::Merge
}

// ── Keeper: a total order with each direction stated ─────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Later,
    More,
    Older,
    Smaller,
}

struct KeeperRule {
    field: &'static str,
    wins: Direction,
    why: &'static str,
}

const KEEPER_ORDER: &[KeeperRule] = &[
    KeeperRule {
        field: "updated",
        wins: Direction::Later,
        why: "the later row is usually the repaired one",
    },
    KeeperRule {
        field: "edges",
        wins: Direction::More,
        why: "inbound references are the fair tiebreak when `updated` is equal",
    },
    KeeperRule {
        field: "visits",
        wins: Direction::More,
        why: "more reads",
    },
    KeeperRule {
        field: "created",
        wins: Direction::Older,
        why: "the older row is the tiebreak when every stronger signal ties (NOT the later row)",
    },
    KeeperRule {
        field: "key",
        wins: Direction::Smaller,
        why: "lexicographically smaller key, last resort",
    },
];

enum FieldValue<'a> {
    Text(&'a str),
    Number(i64),
}

fn field_value<'a>(field: &str, f: &'a RowFacts) -> FieldValue<'a> {
    match field {
        "updated" => FieldValue::Text(&f.updated),
        "created" => FieldValue::Text(&f.created),
        "key" => FieldValue::Text(&f.key),
        "edges" => FieldValue::Number(f.edges),
        "visits" => FieldValue::Number(f.visits),
        other => unreachable!("unknown keeper field {other}"),
    }
}

fn wins(direction: Direction, ord: Ordering) -> bool {
    match direction {
        Direction::Later | Direction::More => ord == Ordering::Greater,
        Direction::Older | Direction::Smaller => ord == Ordering::Less,
    }
}

pub(super) fn keeper_from_facts(a: &RowFacts, b: &RowFacts) -> (String, String, String) {
    for rule in KEEPER_ORDER {
        let (a_val, b_val) = (field_value(rule.field, a), field_value(rule.field, b));
        let ord = match (&a_val, &b_val) {
            (FieldValue::Text(x), FieldValue::Text(y)) => x.cmp(y),
            (FieldValue::Number(x), FieldValue::Number(y)) => x.cmp(y),
            _ => unreachable!("keeper field {} has mixed types", rule.field),
        };
        if ord == Ordering::Equal {
            continue;
        }
        let a_wins = wins(rule.wins, ord);
        let reason = match rule.field {
            "updated" => {
                let (w, l) = if a_wins {
                    (&a.updated, &b.updated)
                } else {
                    (&b.updated, &a.updated)
                };
                format!("later `updated` ({w} vs {l}): {}", rule.why)
            }
            "edges" => {
                let (w, l) = if a_wins {
                    (a.edges, b.edges)
                } else {
                    (b.edges, a.edges)
                };
                format!("same `updated`, so inbound references are a fair tiebreak ({w} vs {l})")
            }
            "visits" => {
                let (w, l) = if a_wins {
                    (a.visits, b.visits)
                } else {
                    (b.visits, a.visits)
                };
                format!("more reads ({w} vs {l} visits)")
            }
            "created" => {
                let older = if a_wins { &a.created } else { &b.created };
                format!("older ({older}) and every stronger signal tied")
            }
            "key" => "tie: the lexicographically smaller key".to_string(),
            other => unreachable!("unknown keeper field {other}"),
        };
        let (keep, absorb) = if a_wins {
            (a.key.clone(), b.key.clone())
        } else {
            (b.key.clone(), a.key.clone())
        };
        return (keep, absorb, reason);
    }
    // Keys are unique, so `key` can never tie; this is only a defensive fallback.
    (
        a.key.clone(),
        b.key.clone(),
        "tie: the lexicographically smaller key".to_string(),
    )
}

// ── Shape primitives (pure strings) ──────────────────────────────────────────────────────────

/// How current a row is, from the words it carries. A revision marker outranks every count:
/// a supersession pair is never a merge (there is nothing to integrate, only a row to delete).
///
/// Rank 0 means the row names itself superseded. An explicit `rev N` / `revision N` ranks
/// `2 + N`, saturating, and outranks the conventions below. Only a row that names no explicit
/// revision falls back to a verbatim capture at 1 or a mirror at 2. Higher is later.
fn revision_rank(text: &str) -> Option<(u32, String)> {
    let t = text.to_lowercase();
    if t.contains("superseded") || t.contains("retracted") || t.contains("obsolete") {
        return Some((0, "names itself superseded".to_string()));
    }
    let tokens: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mut best: Option<(u32, String)> = None;
    for (i, tok) in tokens.iter().enumerate() {
        if (*tok == "rev" || *tok == "revision")
            && let Some(next) = tokens.get(i + 1)
            && let Ok(n) = next.parse::<u32>()
        {
            let rank = 2u32.saturating_add(n);
            if best.as_ref().map(|(r, _)| rank > *r).unwrap_or(true) {
                best = Some((rank, format!("revision {n}")));
            }
        }
    }
    if best.is_some() {
        return best;
    }
    if t.contains("verbatim") {
        return Some((1, "a verbatim capture".to_string()));
    }
    if t.contains("mirror") {
        return Some((2, "a mirror".to_string()));
    }
    None
}

fn supersession_rule(view: &PairView<'_>) -> Option<Verdict> {
    let (lo, hi) = (view.a, view.b);
    let (lo_key, hi_key) = (lo.key.as_str(), hi.key.as_str());
    let reason = match (&lo.rev, &hi.rev) {
        (Some((lr, lm)), Some((hr, hm))) if lr != hr => {
            let (old, old_m, new, new_m) = if lr < hr {
                (lo_key, lm, hi_key, hm)
            } else {
                (hi_key, hm, lo_key, lm)
            };
            let reason = format!(
                "a SUPERSESSION, not a duplicate: {new} carries the later state ({new_m}) and {old} is the superseded record ({old_m}). Delete {old} and leave a pointer from {new} — never merge two revisions of one record."
            );
            return Some(Verdict::Supersede {
                direction: Some((old.to_string(), new.to_string())),
                reason,
            });
        }
        (Some((_, lm)), Some((_, hm))) => format!(
            "both rows name a revision ({lo_key}: {lm}; {hi_key}: {hm}) and the markers do not order them. Read both and delete the superseded one, leaving a pointer — never merge two revisions of one record."
        ),
        (Some((_, m)), None) => format!(
            "a SUPERSESSION, not a duplicate: {lo_key} names a revision ({m}). Read both and delete the superseded one, leaving a pointer from the survivor — never merge two revisions of one record."
        ),
        (None, Some((_, m))) => format!(
            "a SUPERSESSION, not a duplicate: {hi_key} names a revision ({m}). Read both and delete the superseded one, leaving a pointer from the survivor — never merge two revisions of one record."
        ),
        (None, None) => {
            if lo.cites(hi_key) || hi.cites(lo_key) {
                format!(
                    "one row cites the other ({lo_key} <-> {hi_key}), so the relationship is already known: delete the older and leave a pointer — merging would absorb the correction into the row that lacked it."
                )
            } else {
                return None;
            }
        }
    };
    Some(Verdict::Supersede {
        direction: None,
        reason,
    })
}

/// The two currency signals can point at opposite rows. Refusing and naming both beats a plausible
/// keeper: a wrong keeper deletes a correct row and certifies the wrong one as the survivor.
fn signals_disagree_rule(view: &PairView<'_>) -> Option<Verdict> {
    let (lo, hi) = (view.a, view.b);
    if lo.updated == hi.updated || lo.edges == hi.edges {
        return None;
    }
    let (lo_key, hi_key) = (lo.key.as_str(), hi.key.as_str());
    let updated_winner = if lo.updated > hi.updated {
        lo_key
    } else {
        hi_key
    };
    let refs_winner = if lo.edges > hi.edges { lo_key } else { hi_key };
    if updated_winner == refs_winner {
        return None;
    }
    let (upd_win, upd_lose) = if updated_winner == lo_key {
        (&lo.updated, &hi.updated)
    } else {
        (&hi.updated, &lo.updated)
    };
    let (refs_win, refs_lose) = if refs_winner == lo_key {
        (lo.edges, hi.edges)
    } else {
        (hi.edges, lo.edges)
    };
    Some(Verdict::Refuse(format!(
        "the currency signals disagree: `updated` favours {updated_winner} ({upd_win} vs {upd_lose}) but inbound references favour {refs_winner} ({refs_win} vs {refs_lose}). Refusing to guess a keeper — re-read both and decide which is current."
    )))
}

#[cfg(test)]
pub(super) fn classify(key_a: &str, body_a: &str, key_b: &str, body_b: &str) -> Class {
    let fa = RowFacts::synthetic(key_a, body_a);
    let fb = RowFacts::synthetic(key_b, body_b);
    classify_view(&PairView { a: &fa, b: &fb })
}

pub(super) fn key_marker(key: &str) -> Option<Marker> {
    if let Some(stem) = key.strip_suffix('z') {
        let tail = stem.len().checked_sub(4).and_then(|i| stem.get(i..));
        let dash = stem.len().checked_sub(5).and_then(|i| stem.get(i..i + 1));
        if let (Some(tail), Some("-")) = (tail, dash)
            && tail.bytes().all(|b| b.is_ascii_digit())
        {
            return Some(Marker::Clock);
        }
    }
    if let Some(day) = key.len().checked_sub(10).and_then(|i| key.get(i..))
        && is_day(day)
    {
        return Some(Marker::Day);
    }
    None
}

fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
}

fn is_capture(body: &str) -> bool {
    body.starts_with("diff --git")
        || body.contains("\n@@ ") && body.contains("\n+++ ")
        || fenced_share(body) >= 0.6
}

fn is_addressed(body: &str) -> bool {
    body.contains("/issues/")
        || body.contains("/commit/")
        || body.contains("issue #")
        || body.contains("Issue #")
        || has_sha(body)
}

#[cfg(test)]
pub(super) fn is_artifact(key: &str, body: &str) -> bool {
    is_capture(body) && (is_addressed(body) || is_pr_key(key))
}

fn fenced_share(body: &str) -> f64 {
    let mut total = 0usize;
    let mut inside = 0usize;
    let mut fenced = false;
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            inside += 1;
        } else if fenced {
            inside += 1;
        }
    }
    if total == 0 {
        return 0.0;
    }
    inside as f64 / total as f64
}

fn is_pr_key(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("pr") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest.as_bytes().get(digits) == Some(&b'-')
}

pub(super) fn has_sha(body: &str) -> bool {
    body.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| {
        (7..=40).contains(&tok.len())
            && tok.bytes().all(|b| b.is_ascii_hexdigit())
            && tok.bytes().any(|b| b.is_ascii_digit())
            && tok.bytes().any(|b| b.is_ascii_alphabetic())
    })
}

fn same_content(a: &str, b: &str) -> bool {
    let na = normalise(a);
    let nb = normalise(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }
    let la: Vec<&str> = a.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let lb: Vec<&str> = b.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let (short, long) = if la.len() <= lb.len() {
        (&la, &lb)
    } else {
        (&lb, &la)
    };
    let short_chars: usize = short.iter().map(|l| l.chars().count()).sum();
    if short_chars >= 40 && short.iter().all(|line| long.contains(line)) {
        return true;
    }
    let tokens = na.split(' ').count().min(nb.split(' ').count());
    tokens >= 8 && overlap(&na, &nb) >= DUPLICATE_OVERLAP
}

fn normalise(body: &str) -> String {
    body.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn overlap(a: &str, b: &str) -> f64 {
    let sa: HashSet<&str> = a.split(' ').collect();
    let sb: HashSet<&str> = b.split(' ').collect();
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let shared = sa.intersection(&sb).count() as f64;
    shared / sa.union(&sb).count() as f64
}
