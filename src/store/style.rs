//! The written form of smart-caveman: one ruler, shared by the write hint and the finder.
//!
//! The store told every writer to "write in smart-caveman" and never said what that meant.
//! This module is the rule and its instrument (#274):
//!
//! The written spec is `Docs/STYLE.md`. Read it before arguing with a number here.
//!
//! - `glue` — stopword tokens ÷ all tokens > 0.30, judged only once a body carries 40 tokens.
//!   The "small words out" claim, measured. Stopwords are the *droppable* closed class —
//!   pronouns, auxiliaries, conjunctions, quantifiers, hedges — not articles and prepositions,
//!   which English grammar requires: a terse register keeps `the` and `of` and drops the
//!   scaffolding around them. Code spans and `[[links]]` count in the denominator (they are
//!   evidence, never glue), so a body dense in evidence cannot trip.
//! - `filler` — two or more hedge phrases (`in order to`, `note that`, `just`, ...).
//! - `markup` — bold `**` or a line starting `#`: the body is facts, not a document. Bold is
//!   soft evidence (the store's own 2026-10-14 audit found its ruler over-counted bold), a
//!   header is hard.
//!
//! Named exceptions, not accidents: code spans, blockquotes, quoted speech and link tokens never
//! count as glue, and identity rows (`self:*`, stored as `self-<pen>` because keys are slugified,
//! plus `agent-bootstrap`) are prose by design and are never nominated. Words per line, body
//! length and `★` count are deliberately NOT rules: `hygiene-links` is 45 words per line and is
//! one of the cleanest doctrine rows.
//!
//! Nothing here writes, refuses or embeds. The write path passes the hint back beside `queued`
//! so the author sees it while the fix is cheap; the finder returns the same verdict for a
//! sweep. One definition, two readers.

use std::sync::LazyLock;

use regex::Regex;
use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::store::audience::{Reader, ReportScope};
use crate::store::links;

/// The memory that owns this threshold. The row is the store operator's to write; until it
/// exists this module and `Docs/STYLE.md` own the number, argued in
/// <https://git.vn.linuxguru.net/soma/ellmephant/issues/274>.
pub const SPEC: &str = "smart-caveman-style";

pub const GLUE_THRESHOLD: f64 = 0.30;
/// A short body is a label, not prose: its stopword ratio is noise. Glue is judged from here up.
pub const MIN_TOKENS: usize = 40;
pub const FILLER_THRESHOLD: usize = 2;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;

/// Droppable function words: pronouns, auxiliaries, conjunctions, quantifiers, hedges. Articles
/// and prepositions are deliberately absent — grammar, not padding — and the list is kept short
/// so it measures padding rather than vocabulary.
const STOPWORDS: &[&str] = &[
    "again", "all", "also", "am", "and", "any", "are", "be", "because", "been", "being", "both",
    "but", "can", "could", "did", "do", "does", "doing", "done", "down", "each", "few", "further",
    "had", "has", "have", "having", "he", "her", "here", "hers", "him", "his", "how", "i", "if",
    "is", "it", "its", "itself", "just", "me", "more", "most", "my", "no", "nor", "not", "now",
    "once", "only", "or", "other", "our", "out", "own", "same", "she", "should", "so", "some",
    "such", "than", "that", "their", "them", "then", "there", "these", "they", "this", "those",
    "too", "us", "very", "was", "we", "were", "what", "when", "where", "which", "while", "who",
    "why", "will", "would", "you", "your",
];

const FILLERS: &[&str] = &[
    "in order to",
    "it is important",
    "note that",
    "the fact that",
    "very",
    "really",
    "quite",
    "simply",
    "just",
];

static TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_]+").expect("token regex"));

static FILLER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)\b(?:{})\b", FILLERS.join("|"))).expect("filler regex")
});

/// A markdown ATX header: up to three spaces, one to six `#`, then a space or end of line.
/// A bare `#318` is an issue reference, not a header, and this corpus is full of them.
static HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^ {0,3}#{1,6}(?:\s|$)").expect("header regex"));

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StyleMetrics {
    /// Every token in the body outside blockquotes — code spans and `[[links]]` included, so
    /// evidence dilutes glue rather than inflating it.
    pub tokens: usize,
    /// Prose tokens only: the ones eligible to be stopwords.
    pub prose: usize,
    pub stopwords: usize,
    /// Stopword tokens ÷ all tokens, rounded to three places so the reply is stable.
    pub glue: f64,
    pub filler: usize,
    pub bold: usize,
    pub headers: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StyleHint {
    /// Which document owns the threshold, so a score never arrives without an author.
    pub spec: &'static str,
    /// 0-100. Soft: a hint is never a verdict and never a refusal.
    pub score: u8,
    pub reasons: Vec<&'static str>,
    pub metrics: StyleMetrics,
}

/// Identity rows are prose by design: the store already treats them as the exception. Keys are
/// slugified on write, so a pen's `self:<pen>` row is stored and seen here as `self-<pen>`.
pub fn is_identity(key: &str) -> bool {
    key.starts_with("self:") || key.starts_with("self-") || key == "agent-bootstrap"
}

/// Drop blockquoted speech: the author is quoting, not padding.
fn outside_quotes(body: &str) -> String {
    let mut out = String::new();
    for line in body.lines() {
        if line.trim_start().starts_with('>') {
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Prose only: code spans and `[[links]]` are evidence, not glue.
fn prose(text: &str) -> String {
    links::strip_code_spans(&links::strip_links(text))
}

fn token_count(text: &str) -> usize {
    TOKEN_RE.find_iter(text).count()
}

fn count_filler(text: &str) -> usize {
    FILLER_RE.find_iter(text).count()
}

fn count_headers(body: &str) -> usize {
    HEADER_RE.find_iter(body).count()
}

/// The one ruler. `None` means the body is under every threshold.
pub fn style_hint(body: &str) -> Option<StyleHint> {
    let text = outside_quotes(body);
    let prose = prose(&text);
    let tokens = token_count(&text);
    let prose_tokens: Vec<&str> = TOKEN_RE.find_iter(&prose).map(|m| m.as_str()).collect();
    let stopwords = prose_tokens
        .iter()
        .filter(|token| STOPWORDS.contains(&token.to_ascii_lowercase().as_str()))
        .count();
    let glue = if tokens == 0 {
        0.0
    } else {
        // Compare the rounded value we report: 0.3004 must not emit `glue: 0.3` and fire.
        let raw = stopwords as f64 / tokens as f64;
        (raw * 1000.0).round() / 1000.0
    };
    let filler = count_filler(&prose);
    let bold = body.matches("**").count();
    let headers = count_headers(body);

    let mut reasons = Vec::new();
    let mut score = 0.0f64;
    if tokens >= MIN_TOKENS && glue > GLUE_THRESHOLD {
        reasons.push("glue");
        score += 25.0 + (glue - GLUE_THRESHOLD) * 50.0;
    }
    if filler >= FILLER_THRESHOLD {
        reasons.push("filler");
        score += 15.0;
    }
    if bold > 0 {
        reasons.push("bold");
        score += 10.0;
    }
    if headers > 0 {
        reasons.push("headers");
        score += 20.0;
    }
    if reasons.is_empty() {
        return None;
    }
    Some(StyleHint {
        spec: SPEC,
        score: score.min(100.0).round() as u8,
        reasons,
        metrics: StyleMetrics {
            tokens,
            prose: prose_tokens.len(),
            stopwords,
            glue,
            filler,
            bold,
            headers,
        },
    })
}

pub const SCOPE: &str = "visible";

pub const SCOPE_NOTE: &str = "Rows are filtered through the caller's own Reader. Identity rows \
(`self:*`, `agent-bootstrap`) are prose by design and are never nominated; `skipped_identity` \
states how many were skipped. Code spans, blockquotes and `[[links]]` are stripped before counting.";

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub key: String,
    pub title: String,
    pub score: u8,
    pub reasons: Vec<&'static str>,
    pub metrics: StyleMetrics,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub scope: &'static str,
    pub scope_note: &'static str,
    pub scope_info: ReportScope,
    pub total: usize,
    pub returned: usize,
    pub limit: usize,
    /// Visible rows skipped because they are identity prose. Named so the exemption is visible,
    /// not inferred: the `self-` prefix is wider than one pen.
    pub skipped_identity: usize,
    pub rows: Vec<Row>,
}

/// Every VISIBLE row over a threshold on this pass, sorted by score. No encoder, no writes.
pub fn find_seen(conn: &Connection, reader: &Reader, limit: usize) -> Result<Report> {
    let scope = reader.scope();
    let template = "SELECT m.key, m.title, m.body FROM memory m WHERE {pred}";
    let raw = scope.rows(conn, template, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    let scope_info = ReportScope::with_rows(reader, raw.len() as i64);
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut rows: Vec<Row> = Vec::new();
    let mut skipped_identity = 0;
    for (key, title, body) in raw {
        if is_identity(&key) {
            skipped_identity += 1;
            continue;
        }
        let Some(hint) = style_hint(&body) else {
            continue;
        };
        rows.push(Row {
            key,
            title,
            score: hint.score,
            reasons: hint.reasons,
            metrics: hint.metrics,
        });
    }
    rows.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
    let total = rows.len();
    rows.truncate(limit);

    Ok(Report {
        scope: SCOPE,
        scope_note: SCOPE_NOTE,
        scope_info,
        total,
        returned: rows.len(),
        limit,
        skipped_identity,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERSE: &str = "Migration 0046 drops `mail_cursor`.\n\
        Read is a flag on the letter.\n\
        `mail_next` sets it; `mail_index` does not.\n\
        Cursor storage moved into `mail`, beside the row it advances.\n\
        A failed write leaves that cursor untouched, so replay re-reads the same letter.\n\
        Flag semantics: set on read, cleared on delivery, never inferred from position.\n\
        Two cursors disagreeing is a bug in the writer, not a state to reconcile.";

    #[test]
    fn a_terse_claim_is_under_every_threshold() {
        let hint = style_hint(TERSE);
        assert_eq!(hint, None, "{hint:?}");
    }

    #[test]
    fn a_padded_body_carries_the_metrics_that_nominated_it() {
        let body = "It is important to note that the thing is really quite simple. \
                    In order to do this, you just need to be aware of the fact that \
                    the whole process is very straightforward and you will be able to \
                    get it done in no time at all. It is not that the work is hard; \
                    it is simply that there are many small steps which are only there \
                    because they were always there, and nobody has ever taken the time \
                    to ask whether they are still needed, or whether they could be gone.";
        let hint = style_hint(body).expect("padded prose trips the ruler");
        assert!(hint.reasons.contains(&"glue"), "{hint:?}");
        assert!(hint.reasons.contains(&"filler"), "{hint:?}");
        assert!(hint.metrics.glue > GLUE_THRESHOLD);
        assert!(hint.metrics.filler >= FILLER_THRESHOLD);
        assert!(hint.metrics.tokens >= MIN_TOKENS);
        assert_eq!(hint.spec, SPEC);
        assert!(hint.score > 0 && hint.score <= 100);
    }

    #[test]
    fn a_body_dense_in_evidence_is_not_glue() {
        let body = "The guard reads the schema, not a constant:\n\
                    `SELECT name, type, notnull, dflt_value FROM pragma_table_info('mail') \
                    WHERE name IN ('cursor', 'cursor_kind') ORDER BY cid`\n\
                    A second run is safe; a first run is exact.";
        let hint = style_hint(body);
        assert!(
            hint.as_ref().is_none_or(|h| !h.reasons.contains(&"glue")),
            "code is evidence, not padding: {hint:?}"
        );
    }

    #[test]
    fn a_short_body_is_not_judged_for_glue() {
        let body = "It is what it is, and that is all that it is.";
        let hint = style_hint(body);
        assert!(
            hint.as_ref().is_none_or(|h| !h.reasons.contains(&"glue")),
            "a label is not prose: {hint:?}"
        );
    }

    #[test]
    fn markup_is_reported_softly() {
        let hint = style_hint("**bold** header\n# not a document").expect("markup trips");
        assert!(hint.reasons.contains(&"bold"));
        assert!(hint.reasons.contains(&"headers"));
        assert_eq!(hint.metrics.bold, 2);
        assert_eq!(hint.metrics.headers, 1);
    }

    #[test]
    fn an_issue_reference_is_not_a_header() {
        // The corpus starts lines with `#NNN` constantly; markdown ATX needs `#` then a space.
        let body = "#318 merged on a red gate\n#274 landed the style ruler\nplain prose follows.";
        let hint = style_hint(body);
        assert!(
            hint.as_ref()
                .is_none_or(|h| !h.reasons.contains(&"headers")),
            "an issue reference is not a document header: {hint:?}"
        );
    }

    #[test]
    fn identity_rows_are_named_as_the_exception() {
        assert!(is_identity("self:cline"));
        assert!(is_identity("agent-bootstrap"));
        assert!(!is_identity("bootstrap-cline"));
    }

    #[test]
    fn blockquoted_speech_is_prose_and_is_not_counted() {
        let body = "He said:\n> It is important to note that this is just very simple.\n";
        assert_eq!(
            style_hint(body),
            None,
            "quoted speech is not the author's glue"
        );
    }
}
