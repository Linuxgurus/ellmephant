use regex::Regex;
use std::sync::OnceLock;

fn iso_date() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\d{4}-\d{2}-\d{2}").expect("date regex"))
}

/// The date embedded in a key, if the key carries an ISO `YYYY-MM-DD` anywhere.
pub fn date_in_key(key: &str) -> Option<&str> {
    iso_date().find(key).map(|m| m.as_str())
}

/// #340. A key is a stable address; a date in it makes a new address for the same subject.
/// The refusal names the undated key and the two real alternatives, and keeps `force: true`
/// as the deliberate override.
pub fn refusal(key: &str, date: &str) -> String {
    format!(
        "`{key}` carries the date `{date}` in its key. A memory is a durable claim, not an \
occurrence, and its key is a stable address — a dated key fragments one subject into many rows. \
Drop the date (`{date}` belongs in `body` or `source`). If you are recording that something \
happened, that is an occurrence and belongs on the record shelf:\n\
\n    record_append(source=\"<source>\", kind=\"<kind>\", summary=\"…\")\n\
\nIf this is an existing dated claim, rename it in one transaction with `memory_merge \
from={key} into=<undated-key>`. If this really is a memory, pass `force: true` and it will be \
written unchanged.\n\
\nIf the brain you are writing to has no `record` verb yet, pass `force: true` and say why in the \
body — a wall with no exit is how a rule gets routed around."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_iso_date_anywhere_in_the_key() {
        assert_eq!(
            date_in_key("hygiene-2026-12-15-tag-inflection"),
            Some("2026-12-15")
        );
        assert_eq!(date_in_key("actions-2026-10-26"), Some("2026-10-26"));
        assert_eq!(date_in_key("hygiene-hygiene"), None);
        assert_eq!(date_in_key("pr-277"), None);
    }

    #[test]
    fn the_refusal_names_the_undated_way_out() {
        let msg = refusal("hygiene-2026-12-15-tag-inflection", "2026-12-15");
        assert!(msg.contains("record_append("), "{msg}");
        assert!(msg.contains("memory_merge"), "{msg}");
        assert!(msg.contains("force: true"), "{msg}");
        assert!(msg.contains("body") && msg.contains("source"), "{msg}");
    }
}
