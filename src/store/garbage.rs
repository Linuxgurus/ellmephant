//! `memory_garbage` — a cheap, read-only, tunable finder for rows most likely to be garbage.
//!
//! ★ It nominates, it never acts. The score is additive and fully decomposed in the reply, so a
//! reader can see exactly which counters produced it. Nothing here deletes, merges, retags or
//! relinks, and nothing here parses a body for links: every count comes from the tables.
//!
//! ★ `visits` is returned as evidence and NEVER scored. It is a lifetime counter that any
//! `memory_get` increments, including hygiene sweeps, so it measures automation, not interest.
//!
//! Read-only and VISIBLE-scoped: every row is filtered through the caller's `Reader`.

use std::sync::LazyLock;

use regex::Regex;
use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::audience::Reader;
use crate::store::health::LOG_CLASS_PREFIXES;

pub const SCOPE: &str = "visible";

pub const SCOPE_NOTE: &str = "Rows are filtered through the caller's own Reader, and so are the \
link counters: an edge counts only when the OTHER END is visible too. Versions and preload \
membership key off the row itself and off `project`, neither of which has an audience.";

pub const DEFAULT_MIN_SCORE: f64 = 60.0;
pub const DEFAULT_AGE_MIN_DAYS: i64 = 21;
pub const DEFAULT_AGE_POINTS_PER_DAY: f64 = 0.3;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;

/// The scoring signal in one place, so a reader can argue with a number instead of a rank.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Components {
    pub age: f64,
    pub silence: f64,
    pub unlinked: f64,
    #[serde(skip_serializing_if = "is_zero")]
    pub no_outbound: f64,
    pub isolated: f64,
    pub unmaintained: f64,
    pub untagged: f64,
    #[serde(skip_serializing_if = "is_zero")]
    pub text: f64,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Debug, Clone, Serialize)]
pub struct Evidence {
    pub in_links: i64,
    pub out_links: i64,
    pub votes: i64,
    pub visits: i64,
    pub versions: i64,
    pub age_days: i64,
    pub in_preload: bool,
    pub degree: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub class: &'static str,
    pub key: String,
    pub title: String,
    pub score: f64,
    pub components: Components,
    pub reason: String,
    pub likely_verb: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Clone)]
pub struct Args {
    pub min_score: f64,
    pub age_min_days: i64,
    pub age_points_per_day: f64,
    pub max_votes: i64,
    pub max_in_links: i64,
    pub max_out_links: Option<i64>,
    pub include_text_classes: bool,
    pub include_protected: bool,
    pub include_evidence: bool,
    pub limit: usize,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            min_score: DEFAULT_MIN_SCORE,
            age_min_days: DEFAULT_AGE_MIN_DAYS,
            age_points_per_day: DEFAULT_AGE_POINTS_PER_DAY,
            max_votes: 0,
            max_in_links: 0,
            max_out_links: None,
            include_text_classes: false,
            include_protected: false,
            include_evidence: true,
            limit: DEFAULT_LIMIT,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub scope: &'static str,
    pub scope_note: &'static str,
    pub total: usize,
    pub returned: usize,
    pub limit: usize,
    pub include_protected: bool,
    pub include_text_classes: bool,
    pub rows: Vec<Row>,
}

struct Raw {
    key: String,
    title: String,
    body: String,
    tags: String,
    votes: i64,
    visits: i64,
    age_days: i64,
    in_links: i64,
    out_links: i64,
    versions: i64,
    foreign_editor: bool,
    in_preload: bool,
}

pub fn find_seen(conn: &Connection, reader: &Reader, args: &Args) -> Result<Report> {
    let scope = reader.scope();
    // ★ Three `{pred}` occurrences, expanded in place with their binds: the row, an inbound
    // citer, and an outbound memory target. Without the citer predicate the store discloses an
    // edge to a row the caller cannot see, and a hidden citer silently protects a visible row.
    let template = "SELECT m.key, m.title, m.body, m.tags, m.times_useful, m.visits,
                CAST(julianday('now') - julianday(m.created) AS INTEGER) AS age_days,
                (SELECT count(DISTINCT l.from_id) FROM memory_link l
                  WHERE l.to_key = m.key AND l.to_type = 'memory'
                    AND l.from_id IN (SELECT c.id FROM memory c WHERE {pred})) AS in_links,
                (SELECT count(DISTINCT l.to_key) FROM memory_link l
                  WHERE l.from_id = m.id
                    AND (l.to_type = 'project'
                         OR l.to_key IN (SELECT t.key FROM memory t WHERE {pred}))) AS out_links,
                (SELECT count(*) FROM memory_version v
                  WHERE v.type = 'memory' AND v.key = m.key) AS versions,
                EXISTS(SELECT 1 FROM memory_version v JOIN pen p ON p.id = v.edited_by
                        WHERE v.type = 'memory' AND v.key = m.key
                          AND lower(p.name) <> lower(coalesce(m.asserted_by, '')))
                    AS foreign_editor,
                -- The LIKE interpolates `m.key`, which looks like the classic wildcard bug and is
                -- not: keys are slugified to `[a-z0-9-]` at write time, so `%` and `_` cannot appear.
                EXISTS(SELECT 1 FROM project pr
                        WHERE (',' || pr.mem_preload || ',') LIKE '%,' || m.key || ',%')
                    AS in_preload
           FROM memory m WHERE {pred}";
    let rows = scope.rows(conn, template, |r| {
        Ok(Raw {
            key: r.get(0)?,
            title: r.get(1)?,
            body: r.get(2)?,
            tags: r.get(3)?,
            votes: r.get(4)?,
            visits: r.get(5)?,
            age_days: r.get(6)?,
            in_links: r.get(7)?,
            out_links: r.get(8)?,
            versions: r.get(9)?,
            foreign_editor: r.get::<_, i64>(10)? != 0,
            in_preload: r.get::<_, i64>(11)? != 0,
        })
    })?;

    let limit = args.limit.clamp(1, MAX_LIMIT);
    let mut candidates: Vec<Row> = Vec::new();
    for raw in rows {
        if !args.include_protected && (raw.in_preload || raw.votes >= 5 || raw.in_links >= 3) {
            continue;
        }
        if raw.votes > args.max_votes || raw.in_links > args.max_in_links {
            continue;
        }
        if args.max_out_links.is_some_and(|max| raw.out_links > max) {
            continue;
        }
        let Some((score, components, text_class)) = score(&raw, args) else {
            continue;
        };
        if score < args.min_score {
            continue;
        }
        let degree = raw.in_links + raw.out_links;
        let class = class_of(&raw, text_class.is_some());
        let reason = reason(&raw, text_class);
        let likely_verb = verb_of(&raw, text_class.is_some(), degree);
        let evidence = args.include_evidence.then_some(Evidence {
            in_links: raw.in_links,
            out_links: raw.out_links,
            votes: raw.votes,
            visits: raw.visits,
            versions: raw.versions,
            age_days: raw.age_days,
            in_preload: raw.in_preload,
            degree,
        });
        candidates.push(Row {
            class,
            key: raw.key,
            title: raw.title,
            score: (score * 10.0).round() / 10.0,
            components,
            reason,
            likely_verb,
            evidence,
        });
    }
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.key.cmp(&b.key))
    });
    let total = candidates.len();
    candidates.truncate(limit);

    Ok(Report {
        scope: SCOPE,
        scope_note: SCOPE_NOTE,
        total,
        returned: candidates.len(),
        limit,
        include_protected: args.include_protected,
        include_text_classes: args.include_text_classes,
        rows: candidates,
    })
}

fn score(raw: &Raw, args: &Args) -> Option<(f64, Components, Option<&'static str>)> {
    let silence = match raw.votes {
        0 => 20.0,
        1..=4 => 8.0,
        _ => 0.0,
    };
    let unlinked = match raw.in_links {
        0 => 15.0,
        1..=2 => 5.0,
        _ => 0.0,
    };
    let no_outbound = if raw.out_links == 0 { 5.0 } else { 0.0 };
    let isolated = if raw.in_links + raw.out_links == 0 {
        10.0
    } else {
        0.0
    };
    let unmaintained = if raw.versions == 0 {
        10.0
    } else if raw.foreign_editor {
        0.0
    } else {
        4.0
    };
    let untagged = if raw.tags.is_empty() { 5.0 } else { 0.0 };
    let age = if raw.age_days < args.age_min_days {
        0.0
    } else {
        args.age_points_per_day * (raw.age_days - args.age_min_days) as f64
    };
    let text_class =
        if args.include_text_classes && raw.votes == 0 && raw.in_links == 0 && raw.versions == 0 {
            text_class(raw)
        } else {
            None
        };
    let text = if text_class.is_some() { 15.0 } else { 0.0 };

    let components = Components {
        age,
        silence,
        unlinked,
        no_outbound,
        isolated,
        unmaintained,
        untagged,
        text,
    };
    let total = age + silence + unlinked + no_outbound + isolated + unmaintained + untagged + text;
    Some((total.min(100.0), components, text_class))
}

fn class_of(raw: &Raw, has_text: bool) -> &'static str {
    let degree = raw.in_links + raw.out_links;
    if has_text && raw.votes == 0 && raw.in_links == 0 && raw.versions == 0 {
        "record"
    } else if raw.votes == 0 && raw.in_links == 0 && raw.versions == 0 && !raw.in_preload {
        "undefended"
    } else if degree == 0 {
        "isolated"
    } else if raw.in_links == 0 {
        "unlinked-in"
    } else if raw.out_links == 0 {
        "no-outbound"
    } else if raw.tags.is_empty() {
        "untagged"
    } else if raw.versions == 0 {
        "never-touched"
    } else {
        "peripheral"
    }
}

fn verb_of(raw: &Raw, has_text: bool, degree: i64) -> &'static str {
    if raw.in_preload {
        "read"
    } else if has_text && raw.versions == 0 {
        "delete"
    } else if raw.tags.is_empty() {
        "retag"
    } else if degree == 0 {
        "relink"
    } else if raw.versions == 0 {
        "rewrite"
    } else {
        "read"
    }
}

fn reason(raw: &Raw, text: Option<&'static str>) -> String {
    let preload = if raw.in_preload {
        "in a preload"
    } else {
        "not in a preload"
    };
    let text = text.map_or_else(String::new, |t| format!(", text class `{t}`"));
    format!(
        "{} votes, {} inbound, {} outbound, {} versions, {preload}, {} days old{text}",
        raw.votes, raw.in_links, raw.out_links, raw.versions, raw.age_days
    )
}

static TIMESTAMP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{2}:\d{2}(?::\d{2})?Z\b").expect("timestamp regex"));
static DATED_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-\d{4}-\d{2}-\d{2}$").expect("date regex"));

/// Text-shaped evidence, applied only to rows with no votes, no inbound links and no versions.
fn text_class(raw: &Raw) -> Option<&'static str> {
    let key = raw.key.as_str();
    if LOG_CLASS_PREFIXES.iter().any(|p| key.starts_with(p)) {
        return Some("log-prefix");
    }
    if key.starts_with("mx1-") || key.starts_with("probe-") {
        return Some("test-fixture");
    }
    if key.starts_with("handover-") || DATED_KEY_RE.is_match(key) {
        return Some("dated-key");
    }
    if TIMESTAMP_RE.find_iter(&raw.body).count() >= 3 {
        return Some("timestamps");
    }
    if raw.body.chars().count() < 100 {
        return Some("short-body");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(votes: i64, in_links: i64, out_links: i64, versions: i64, age_days: i64) -> Raw {
        Raw {
            key: "k".into(),
            title: "t".into(),
            body: "b".into(),
            tags: "tag".into(),
            votes,
            visits: 0,
            age_days,
            in_links,
            out_links,
            versions,
            foreign_editor: false,
            in_preload: false,
        }
    }

    #[test]
    fn age_is_a_floor_then_linear() {
        let args = Args::default();
        assert_eq!(score(&raw(0, 0, 0, 0, 20), &args).unwrap().0, 60.0);
        let young = score(&raw(0, 0, 0, 0, 21), &args).unwrap().0;
        let older = score(&raw(0, 0, 0, 0, 121), &args).unwrap().0;
        assert_eq!(young, 60.0);
        assert_eq!(older, 90.0);
    }

    #[test]
    fn a_protected_rows_signals_carry_no_points() {
        let args = Args::default();
        let (score, components, _) = score(&raw(5, 3, 3, 2, 100), &args).unwrap();
        assert_eq!(components.silence, 0.0);
        assert_eq!(components.unlinked, 0.0);
        assert_eq!(components.no_outbound, 0.0);
        assert_eq!(score, 27.7, "age plus the foreign-free edit");
    }

    #[test]
    fn text_classes_need_the_guard() {
        let args = Args {
            include_text_classes: true,
            ..Args::default()
        };
        let mut r = raw(0, 0, 0, 0, 0);
        r.tags = "t".into();
        r.key = "hygiene-run".into();
        let (_, components, class) = score(&r, &args).unwrap();
        assert_eq!(class, Some("log-prefix"));
        assert_eq!(components.text, 15.0);

        r.versions = 1;
        let (_, components, class) = score(&r, &args).unwrap();
        assert_eq!(class, None);
        assert_eq!(components.text, 0.0);
    }
}
