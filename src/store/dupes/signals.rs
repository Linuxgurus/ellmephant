use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use super::facts::PairView;

pub(super) const SHARED_IDENTIFIERS_CAP: usize = 8;
pub(super) const PARAPHRASE_TITLE_JACCARD: f64 = 0.5;
pub(super) const PARAPHRASE_LINE_OVERLAP_MAX: f64 = 0.1;

static IDENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
        (?P<url>https?://[^\s`"'<>()]+)
        | (?P<route>\b(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+/[A-Za-z0-9_./{}<>:%~$?&=+-]*)
        | (?P<path>(?:\.{1,2}/|/)?(?:[A-Za-z0-9_.{}<>-]+/)+[A-Za-z0-9_.{}<>:-]+)
        | (?P<wikilink>\[\[(?:prj:)?[a-z0-9-]+\]\])
        | (?P<flag>(?:^|[^A-Za-z0-9_-])--?[A-Za-z][A-Za-z0-9_-]*)
        | (?P<qualified>\b[A-Za-z_][A-Za-z0-9_]{1,}\.[A-Za-z_][A-Za-z0-9_]{1,}\b)
        | (?P<namespaced>\b[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\b)
        | (?P<call>\b[A-Za-z_][A-Za-z0-9_]*)\(
        | (?P<snake>\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b)
        | (?P<error>\b(?:E[0-9]{4}|[A-Z][A-Z0-9]*_[A-Z0-9_]+)\b)
        "#,
    )
    .expect("identifier regex")
});

static BACKTICK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`([^`\n]+)`").expect("backtick regex"));

static TITLE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9]+").expect("title token regex"));

static FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([a-z][a-z0-9_-]{1,})\s*[:=]\s*([A-Za-z0-9_.{}/<>+-]+)").expect("field regex")
});

static STATUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:status(?:\s+code)?\s*[:=]?\s*|returns?\s+|->\s*|HTTP\s+)([1-5][0-9]{2})\b")
        .expect("status regex")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Contradiction {
    pub(super) identifier: String,
    pub(super) field: String,
    pub(super) value_a: String,
    pub(super) value_b: String,
}

#[derive(Debug, Clone)]
pub(super) struct PairSignals {
    pub(super) shared_identifiers: Vec<String>,
    pub(super) title_jaccard: f64,
    pub(super) line_overlap: f64,
    pub(super) same_mechanism: Vec<String>,
    pub(super) contradiction: Option<Contradiction>,
}

impl PairSignals {
    pub(super) fn paraphrase(&self) -> bool {
        (self.shared_identifiers.len() >= 2 && self.line_overlap <= PARAPHRASE_LINE_OVERLAP_MAX)
            || self.title_jaccard >= PARAPHRASE_TITLE_JACCARD
    }
}

pub(super) fn pair_signals(view: &PairView<'_>) -> PairSignals {
    let ids_a = extract_identifiers(&view.a.body);
    let ids_b = extract_identifiers(&view.b.body);
    let shared_identifiers: Vec<String> = ids_a
        .intersection(&ids_b)
        .take(SHARED_IDENTIFIERS_CAP)
        .cloned()
        .collect();
    let title_jaccard = title_jaccard(&view.a.title, &view.b.title);
    let line_overlap = line_overlap(&view.a.body, &view.b.body);
    let contradiction = find_contradiction(&view.a.body, &view.b.body);

    let mut same_mechanism = Vec::new();
    if shared_identifiers.len() >= 2 && line_overlap <= PARAPHRASE_LINE_OVERLAP_MAX {
        same_mechanism.push(format!(
            "shared identifiers: {}",
            shared_identifiers.join(", ")
        ));
    }
    if title_jaccard >= PARAPHRASE_TITLE_JACCARD {
        same_mechanism.push(format!(
            "title token Jaccard {title_jaccard:.2} >= {PARAPHRASE_TITLE_JACCARD:.2}"
        ));
    }
    if let Some(c) = &contradiction {
        same_mechanism.push(format!(
            "contradiction on `{}` for {}: {} vs {}",
            c.field, c.identifier, c.value_a, c.value_b
        ));
    }

    PairSignals {
        shared_identifiers,
        title_jaccard,
        line_overlap,
        same_mechanism,
        contradiction,
    }
}

fn find_contradiction(a: &str, b: &str) -> Option<Contradiction> {
    let claims_a = claim_map(a);
    let claims_b = claim_map(b);
    let mut conflicts = Vec::new();
    for (key, values_a) in &claims_a {
        let Some(values_b) = claims_b.get(key) else {
            continue;
        };
        if values_a.is_disjoint(values_b) {
            let (identifier, field) = key;
            conflicts.push(Contradiction {
                identifier: identifier.clone(),
                field: field.clone(),
                value_a: values_a.iter().cloned().collect::<Vec<_>>().join("/"),
                value_b: values_b.iter().cloned().collect::<Vec<_>>().join("/"),
            });
        }
    }
    conflicts.sort_by(|x, y| {
        y.identifier
            .len()
            .cmp(&x.identifier.len())
            .then_with(|| x.identifier.cmp(&y.identifier))
            .then_with(|| x.field.cmp(&y.field))
    });
    conflicts.into_iter().next()
}

fn claim_map(body: &str) -> BTreeMap<(String, String), BTreeSet<String>> {
    let mut claims: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for line in body.lines() {
        let fields = line_claims(line);
        if fields.is_empty() {
            continue;
        }
        let ids = extract_identifiers(line);
        for id in ids {
            for (field, value) in &fields {
                claims
                    .entry((id.clone(), field.clone()))
                    .or_default()
                    .insert(value.clone());
            }
        }
    }
    claims
}

fn line_claims(line: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for caps in FIELD_RE.captures_iter(line) {
        let field = caps[1].to_ascii_lowercase();
        if matches!(
            field.as_str(),
            "http" | "https" | "ftp" | "mailto" | "prj" | "see"
        ) {
            continue;
        }
        let value = caps[2]
            .trim_end_matches(['.', ',', ';', ':'])
            .to_ascii_lowercase();
        if !value.is_empty() && !out.iter().any(|(f, v)| *f == field && *v == value) {
            out.push((field, value));
        }
    }
    for caps in STATUS_RE.captures_iter(line) {
        let value = caps[1].to_string();
        if !out.iter().any(|(f, v)| f == "status" && *v == value) {
            out.push(("status".to_string(), value));
        }
    }
    out
}

fn extract_identifiers(body: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for caps in IDENT_RE.captures_iter(body) {
        let raw = if let Some(m) = caps.name("flag") {
            let s = m.as_str();
            s.trim_start_matches(|c: char| c != '-')
        } else {
            [
                "url",
                "route",
                "path",
                "wikilink",
                "qualified",
                "namespaced",
                "call",
                "snake",
                "error",
            ]
            .iter()
            .find_map(|name| caps.name(name).map(|m| m.as_str()))
            .unwrap_or_default()
        };
        if let Some(tok) = clean_identifier(raw) {
            out.insert(tok);
        }
    }
    for caps in BACKTICK_RE.captures_iter(body) {
        let span = caps[1].trim();
        if span.is_empty() {
            continue;
        }
        let words: Vec<&str> = span.split_whitespace().collect();
        if words.len() > 1 {
            let has_signal = span.contains("--")
                || span.contains('/')
                || span.contains('_')
                || span.contains('.')
                || span.contains('(')
                || span.contains('=');
            if has_signal && span.len() <= 120 {
                out.insert(words.join(" "));
            }
        } else if span.len() >= 2
            && span
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            out.insert(span.to_string());
        }
    }
    out
}

fn clean_identifier(raw: &str) -> Option<String> {
    let token = raw.trim_end_matches(['.', ',', ';', ':']);
    if token.len() < 2 {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    if matches!(lower.as_str(), "e.g" | "i.e") {
        return None;
    }
    Some(token.to_string())
}

fn title_tokens(title: &str) -> BTreeSet<String> {
    TITLE_TOKEN_RE
        .find_iter(&title.to_ascii_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

fn title_jaccard(a: &str, b: &str) -> f64 {
    let sa = title_tokens(a);
    let sb = title_tokens(b);
    if sa.is_empty() && sb.is_empty() {
        return 0.0;
    }
    let shared = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    shared / union
}

fn line_overlap(a: &str, b: &str) -> f64 {
    let la: BTreeSet<&str> = a.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let lb: BTreeSet<&str> = b.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if la.is_empty() || lb.is_empty() {
        return 0.0;
    }
    let shared = la.intersection(&lb).count() as f64;
    let smaller = la.len().min(lb.len()) as f64;
    shared / smaller
}
