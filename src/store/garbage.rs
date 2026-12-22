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
use crate::store::audience::{Reader, ReportScope};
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
    pub scope_info: ReportScope,
    pub total: usize,
    pub returned: usize,
    pub limit: usize,
    pub include_protected: bool,
    pub include_text_classes: bool,
    pub rows: Vec<Row>,
}

/// A row's counters, enriched into the domain object every criterion is evaluated against.
#[derive(Debug)]
struct Candidate {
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

impl Candidate {
    fn degree(&self) -> i64 {
        self.in_links + self.out_links
    }
}

/// ★ Three `{pred}` occurrences, expanded in place with their binds: the row, an inbound
/// citer, and an outbound memory target. Without the citer predicate the store discloses an
/// edge to a row the caller cannot see, and a hidden citer silently protects a visible row.
const CANDIDATE_SQL: &str = "SELECT m.key, m.title, m.body, m.tags, m.times_useful, m.visits,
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

/// A rot criterion as a predicate over a `Candidate`. Each criterion is defined exactly once,
/// here and below; the score weights, classes, verbs and reason prose all read these specs and
/// never re-test a counter on their own.
#[derive(Clone, Copy)]
struct Spec {
    holds: fn(&Candidate) -> bool,
}

impl Spec {
    const fn new(holds: fn(&Candidate) -> bool) -> Self {
        Self { holds }
    }

    fn holds(&self, candidate: &Candidate) -> bool {
        (self.holds)(candidate)
    }
}

static UNVOTED: Spec = Spec::new(|c| c.votes == 0);
static UNLINKED: Spec = Spec::new(|c| c.in_links == 0);
static NO_OUTBOUND: Spec = Spec::new(|c| c.out_links == 0);
static ISOLATED: Spec = Spec::new(|c| c.degree() == 0);
static UNTAGGED: Spec = Spec::new(|c| c.tags.is_empty());
static NEVER_TOUCHED: Spec = Spec::new(|c| c.versions == 0);
static IN_PRELOAD: Spec = Spec::new(|c| c.in_preload);
/// No votes, no inbound links, no versions: no defence and no history.
static UNDEFENDED: Spec =
    Spec::new(|c| UNVOTED.holds(c) && UNLINKED.holds(c) && NEVER_TOUCHED.holds(c));

/// One score signal: the component it fills and the points its spec contributes. The numbers
/// live beside the spec they score, not inline in `score`.
struct ScoreSpec {
    points: fn(&Candidate, &Args) -> f64,
    assign: fn(&mut Components, f64),
}

const POINTS_SILENCE_UNVOTED: f64 = 20.0;
const POINTS_SILENCE_FEW: f64 = 8.0;
const POINTS_UNLINKED_NONE: f64 = 15.0;
const POINTS_UNLINKED_FEW: f64 = 5.0;
const POINTS_NO_OUTBOUND: f64 = 5.0;
const POINTS_ISOLATED: f64 = 10.0;
const POINTS_UNMAINTAINED: f64 = 10.0;
const POINTS_MAINTAINED_FOREIGN_FREE: f64 = 4.0;
const POINTS_UNTAGGED: f64 = 5.0;
const POINTS_TEXT_CLASS: f64 = 15.0;

static SCORE_SPECS: &[ScoreSpec] = &[
    ScoreSpec {
        points: age_points,
        assign: |c, v| c.age = v,
    },
    ScoreSpec {
        points: |c, _| silence_points(c),
        assign: |c, v| c.silence = v,
    },
    ScoreSpec {
        points: |c, _| unlinked_points(c),
        assign: |c, v| c.unlinked = v,
    },
    ScoreSpec {
        points: |c, _| no_outbound_points(c),
        assign: |c, v| c.no_outbound = v,
    },
    ScoreSpec {
        points: |c, _| isolated_points(c),
        assign: |c, v| c.isolated = v,
    },
    ScoreSpec {
        points: |c, _| unmaintained_points(c),
        assign: |c, v| c.unmaintained = v,
    },
    ScoreSpec {
        points: |c, _| untagged_points(c),
        assign: |c, v| c.untagged = v,
    },
    ScoreSpec {
        points: |c, args| text_points(text_verdict(c, args)),
        assign: |c, v| c.text = v,
    },
];

struct ClassSpec {
    class: &'static str,
    applies: fn(&Candidate, bool) -> bool,
}

static CLASS_SPECS: &[ClassSpec] = &[
    ClassSpec {
        class: "record",
        applies: |c, has_text| has_text && UNDEFENDED.holds(c),
    },
    ClassSpec {
        class: "undefended",
        applies: |c, _| UNDEFENDED.holds(c) && !IN_PRELOAD.holds(c),
    },
    ClassSpec {
        class: "isolated",
        applies: |c, _| ISOLATED.holds(c),
    },
    ClassSpec {
        class: "unlinked-in",
        applies: |c, _| UNLINKED.holds(c),
    },
    ClassSpec {
        class: "no-outbound",
        applies: |c, _| NO_OUTBOUND.holds(c),
    },
    ClassSpec {
        class: "untagged",
        applies: |c, _| UNTAGGED.holds(c),
    },
    ClassSpec {
        class: "never-touched",
        applies: |c, _| NEVER_TOUCHED.holds(c),
    },
];
const PERIPHERAL_CLASS: &str = "peripheral";

struct VerbSpec {
    verb: &'static str,
    applies: fn(&Candidate, bool) -> bool,
}

static VERB_SPECS: &[VerbSpec] = &[
    VerbSpec {
        verb: "read",
        applies: |c, _| IN_PRELOAD.holds(c),
    },
    VerbSpec {
        verb: "delete",
        applies: |c, has_text| has_text && NEVER_TOUCHED.holds(c),
    },
    VerbSpec {
        verb: "retag",
        applies: |c, _| UNTAGGED.holds(c),
    },
    VerbSpec {
        verb: "relink",
        applies: |c, _| ISOLATED.holds(c),
    },
    VerbSpec {
        verb: "rewrite",
        applies: |c, _| NEVER_TOUCHED.holds(c),
    },
];
const DEFAULT_VERB: &str = "read";

pub fn find_seen(conn: &Connection, reader: &Reader, args: &Args) -> Result<Report> {
    let scope = reader.scope();
    let rows = scope.rows(conn, CANDIDATE_SQL, |r| {
        Ok(Candidate {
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

    let scope_info = ReportScope::with_rows(reader, rows.len() as i64);
    let limit = args.limit.clamp(1, MAX_LIMIT);
    let mut candidates: Vec<Row> = rows
        .into_iter()
        .filter_map(|raw| nominated(raw, args))
        .collect();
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
        scope_info,
        total,
        returned: candidates.len(),
        limit,
        include_protected: args.include_protected,
        include_text_classes: args.include_text_classes,
        rows: candidates,
    })
}

/// The row, or `None` when the caller's filters or the score exclude it.
fn nominated(candidate: Candidate, args: &Args) -> Option<Row> {
    if !args.include_protected
        && (candidate.in_preload || candidate.votes >= 5 || candidate.in_links >= 3)
    {
        return None;
    }
    if candidate.votes > args.max_votes || candidate.in_links > args.max_in_links {
        return None;
    }
    if args
        .max_out_links
        .is_some_and(|max| candidate.out_links > max)
    {
        return None;
    }
    let (score, components, text_class) = score(&candidate, args)?;
    if score < args.min_score {
        return None;
    }
    let degree = candidate.degree();
    let evidence = args.include_evidence.then_some(Evidence {
        in_links: candidate.in_links,
        out_links: candidate.out_links,
        votes: candidate.votes,
        visits: candidate.visits,
        versions: candidate.versions,
        age_days: candidate.age_days,
        in_preload: candidate.in_preload,
        degree,
    });
    let class = class_of(&candidate, text_class.is_some());
    let reason = reason(&candidate, text_class);
    let likely_verb = verb_of(&candidate, text_class.is_some());
    Some(Row {
        class,
        key: candidate.key,
        title: candidate.title,
        score: (score * 10.0).round() / 10.0,
        components,
        reason,
        likely_verb,
        evidence,
    })
}

fn age_points(candidate: &Candidate, args: &Args) -> f64 {
    if candidate.age_days < args.age_min_days {
        0.0
    } else {
        args.age_points_per_day * (candidate.age_days - args.age_min_days) as f64
    }
}

fn silence_points(candidate: &Candidate) -> f64 {
    if UNVOTED.holds(candidate) {
        POINTS_SILENCE_UNVOTED
    } else if (1..=4).contains(&candidate.votes) {
        POINTS_SILENCE_FEW
    } else {
        0.0
    }
}

fn unlinked_points(candidate: &Candidate) -> f64 {
    if UNLINKED.holds(candidate) {
        POINTS_UNLINKED_NONE
    } else if (1..=2).contains(&candidate.in_links) {
        POINTS_UNLINKED_FEW
    } else {
        0.0
    }
}

fn no_outbound_points(candidate: &Candidate) -> f64 {
    if NO_OUTBOUND.holds(candidate) {
        POINTS_NO_OUTBOUND
    } else {
        0.0
    }
}

fn isolated_points(candidate: &Candidate) -> f64 {
    if ISOLATED.holds(candidate) {
        POINTS_ISOLATED
    } else {
        0.0
    }
}

fn unmaintained_points(candidate: &Candidate) -> f64 {
    if NEVER_TOUCHED.holds(candidate) {
        POINTS_UNMAINTAINED
    } else if candidate.foreign_editor {
        0.0
    } else {
        POINTS_MAINTAINED_FOREIGN_FREE
    }
}

fn untagged_points(candidate: &Candidate) -> f64 {
    if UNTAGGED.holds(candidate) {
        POINTS_UNTAGGED
    } else {
        0.0
    }
}

fn text_points(text: Option<&'static str>) -> f64 {
    if text.is_some() {
        POINTS_TEXT_CLASS
    } else {
        0.0
    }
}

/// The score is the composition of `SCORE_SPECS`; the returned text class is the same verdict
/// the text signal scored.
fn score(candidate: &Candidate, args: &Args) -> Option<(f64, Components, Option<&'static str>)> {
    let text_class = text_verdict(candidate, args);
    let mut components = Components::default();
    for spec in SCORE_SPECS {
        let points = (spec.points)(candidate, args);
        (spec.assign)(&mut components, points);
    }
    let total = components.age
        + components.silence
        + components.unlinked
        + components.no_outbound
        + components.isolated
        + components.unmaintained
        + components.untagged
        + components.text;
    Some((total.min(100.0), components, text_class))
}

fn class_of(candidate: &Candidate, has_text: bool) -> &'static str {
    CLASS_SPECS
        .iter()
        .find(|spec| (spec.applies)(candidate, has_text))
        .map_or(PERIPHERAL_CLASS, |spec| spec.class)
}

fn verb_of(candidate: &Candidate, has_text: bool) -> &'static str {
    VERB_SPECS
        .iter()
        .find(|spec| (spec.applies)(candidate, has_text))
        .map_or(DEFAULT_VERB, |spec| spec.verb)
}

fn reason(candidate: &Candidate, text: Option<&'static str>) -> String {
    let preload = if IN_PRELOAD.holds(candidate) {
        "in a preload"
    } else {
        "not in a preload"
    };
    let text = text.map_or_else(String::new, |t| format!(", text class `{t}`"));
    format!(
        "{} votes, {} inbound, {} outbound, {} versions, {preload}, {} days old{text}",
        candidate.votes,
        candidate.in_links,
        candidate.out_links,
        candidate.versions,
        candidate.age_days
    )
}

static TIMESTAMP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{2}:\d{2}(?::\d{2})?Z\b").expect("timestamp regex"));
static DATED_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-\d{4}-\d{2}-\d{2}$").expect("date regex"));

/// Text-shaped evidence, applied only to rows with no votes, no inbound links and no versions.
struct TextClassSpec {
    class: &'static str,
    applies: fn(&Candidate) -> bool,
}

static TEXT_CLASS_SPECS: &[TextClassSpec] = &[
    TextClassSpec {
        class: "log-prefix",
        applies: |c| LOG_CLASS_PREFIXES.iter().any(|p| c.key.starts_with(p)),
    },
    TextClassSpec {
        class: "test-fixture",
        applies: |c| c.key.starts_with("mx1-") || c.key.starts_with("probe-"),
    },
    TextClassSpec {
        class: "dated-key",
        applies: |c| c.key.starts_with("handover-") || DATED_KEY_RE.is_match(&c.key),
    },
    TextClassSpec {
        class: "timestamps",
        applies: |c| TIMESTAMP_RE.find_iter(&c.body).count() >= 3,
    },
    TextClassSpec {
        class: "short-body",
        applies: |c| c.body.chars().count() < 100,
    },
];

fn text_class(candidate: &Candidate) -> Option<&'static str> {
    TEXT_CLASS_SPECS
        .iter()
        .find(|spec| (spec.applies)(candidate))
        .map(|spec| spec.class)
}

/// The text-class conviction, guarded by the undefended shape and the caller's opt-in.
fn text_verdict(candidate: &Candidate, args: &Args) -> Option<&'static str> {
    if args.include_text_classes && UNDEFENDED.holds(candidate) {
        text_class(candidate)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(votes: i64, in_links: i64, out_links: i64, versions: i64, age_days: i64) -> Candidate {
        Candidate {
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

    fn round1(v: f64) -> f64 {
        (v * 10.0).round() / 10.0
    }

    fn sum(components: &Components) -> f64 {
        components.age
            + components.silence
            + components.unlinked
            + components.no_outbound
            + components.isolated
            + components.unmaintained
            + components.untagged
            + components.text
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
        assert_eq!(class_of(&r, class.is_some()), "record");
        assert_eq!(verb_of(&r, class.is_some()), "delete");

        r.versions = 1;
        let (_, components, class) = score(&r, &args).unwrap();
        assert_eq!(class, None);
        assert_eq!(components.text, 0.0);
    }

    #[test]
    fn each_class_scores_and_proposes_from_the_same_spec() {
        let args = Args::default();
        let cases: Vec<(Candidate, &str, &str, f64)> = vec![
            (raw(0, 0, 0, 0, 21), "undefended", "relink", 60.0),
            (raw(1, 0, 0, 1, 0), "isolated", "relink", 42.0),
            (raw(1, 0, 1, 1, 0), "unlinked-in", "read", 27.0),
            (raw(1, 1, 0, 1, 0), "no-outbound", "read", 22.0),
            (raw(1, 1, 1, 0, 0), "never-touched", "rewrite", 23.0),
            (raw(5, 3, 3, 2, 100), "peripheral", "read", 27.7),
        ];
        for (candidate, class, verb, expected_score) in cases {
            let (score, components, text) = score(&candidate, &args).unwrap();
            let has_text = text.is_some();
            assert_eq!(
                class_of(&candidate, has_text),
                class,
                "class for {candidate:?}"
            );
            assert_eq!(
                verb_of(&candidate, has_text),
                verb,
                "verb for {candidate:?}"
            );
            assert_eq!(round1(score), expected_score, "score for {candidate:?}");
            assert_eq!(score, sum(&components).min(100.0));
        }

        let mut untagged = raw(1, 1, 1, 1, 0);
        untagged.tags.clear();
        let (total, _, text) = score(&untagged, &args).unwrap();
        assert_eq!(round1(total), 22.0);
        assert_eq!(class_of(&untagged, text.is_some()), "untagged");
        assert_eq!(verb_of(&untagged, text.is_some()), "retag");

        let mut preloaded = raw(0, 0, 0, 0, 100);
        preloaded.in_preload = true;
        let (total, _, text) = score(&preloaded, &args).unwrap();
        assert_eq!(round1(total), 83.7);
        assert_eq!(class_of(&preloaded, text.is_some()), "isolated");
        assert_eq!(verb_of(&preloaded, text.is_some()), "read");
    }

    #[test]
    fn score_class_verb_and_reason_agree_on_the_shared_specs() {
        let args = Args {
            include_text_classes: true,
            ..Args::default()
        };
        let mut text_record = raw(0, 0, 0, 0, 0);
        text_record.key = "hygiene-run".into();
        let mut preloaded = raw(0, 0, 0, 0, 100);
        preloaded.in_preload = true;
        let candidates = [
            raw(0, 0, 0, 0, 21),
            raw(1, 0, 0, 1, 0),
            raw(1, 0, 1, 1, 0),
            raw(1, 1, 0, 1, 0),
            raw(1, 1, 1, 0, 0),
            raw(5, 3, 3, 2, 100),
            text_record,
            preloaded,
        ];

        for candidate in &candidates {
            let (score, components, text) = score(candidate, &args).unwrap();
            let has_text = text.is_some();
            let class = class_of(candidate, has_text);
            let verb = verb_of(candidate, has_text);
            let reason = reason(candidate, text);

            assert_eq!(score, sum(&components).min(100.0));
            assert_eq!(
                components.text > 0.0,
                text.is_some(),
                "text points follow the text verdict: {candidate:?}"
            );
            if UNDEFENDED.holds(candidate) && !IN_PRELOAD.holds(candidate) {
                assert!(
                    matches!(class, "undefended" | "record"),
                    "{class} for {candidate:?}"
                );
            }
            if has_text {
                assert!(UNDEFENDED.holds(candidate));
                assert_eq!(class, "record");
                let expected_verb = if IN_PRELOAD.holds(candidate) {
                    "read"
                } else {
                    "delete"
                };
                assert_eq!(verb, expected_verb);
            }
            match class {
                "record" => {
                    assert!(has_text);
                    assert_eq!(components.text, POINTS_TEXT_CLASS);
                }
                "undefended" => {
                    assert!(UNDEFENDED.holds(candidate) && !IN_PRELOAD.holds(candidate));
                    assert_ne!(verb, "read");
                }
                "isolated" => assert!(ISOLATED.holds(candidate)),
                "unlinked-in" => assert!(UNLINKED.holds(candidate)),
                "no-outbound" => assert!(NO_OUTBOUND.holds(candidate)),
                "untagged" => assert!(UNTAGGED.holds(candidate)),
                "never-touched" => assert!(NEVER_TOUCHED.holds(candidate)),
                "peripheral" => {}
                other => panic!("unexpected class {other}"),
            }
            match verb {
                "retag" => {
                    assert!(UNTAGGED.holds(candidate) && !IN_PRELOAD.holds(candidate));
                }
                "relink" => {
                    assert!(ISOLATED.holds(candidate) && !IN_PRELOAD.holds(candidate));
                }
                "rewrite" => {
                    assert!(NEVER_TOUCHED.holds(candidate) && !IN_PRELOAD.holds(candidate));
                }
                "delete" => assert!(has_text && NEVER_TOUCHED.holds(candidate)),
                "read" => {}
                other => panic!("unexpected verb {other}"),
            }
            let preload_phrase = if IN_PRELOAD.holds(candidate) {
                ", in a preload, "
            } else {
                ", not in a preload, "
            };
            assert!(
                reason.contains(preload_phrase),
                "{reason} for {candidate:?}"
            );
            if let Some(label) = text {
                assert!(reason.contains(&format!("text class `{label}`")));
            }
        }
    }
}
