use sha2::{Digest, Sha256};

const PROBE_KEY: &str = "projection-probe";
const PROBE_TITLE: &str = "Projection probe";
const PROBE_BODY: &str = "body with a [[wiki-link]]";
const PROBE_EXTRA_TITLE: &str = "Project probe";
const PROBE_EXTRA_GOAL: &str = "goal with a [[wiki-link]]";
const PROBE_EXTRA_STATE: &str = "state";
pub const STATE_EMBED_CAP: usize = 2_000;

pub fn fingerprint() -> String {
    let memory = embed_document(PROBE_KEY, PROBE_TITLE, PROBE_BODY);
    let extra = secondary_document(PROBE_EXTRA_TITLE, PROBE_EXTRA_GOAL, PROBE_EXTRA_STATE);
    let mut h = Sha256::new();
    h.update(memory.as_bytes());
    h.update(b"\0");
    h.update(extra.as_bytes());
    h.update(b"\0chunk-vectors:v1");
    crate::hex::encode(&h.finalize())
}

pub fn embed_document(key: &str, title: &str, body: &str) -> String {
    let body = crate::store::links::strip_links(body);
    [key.trim(), title.trim(), body.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn secondary_document(title: &str, goal: &str, state: &str) -> String {
    let goal = crate::store::links::strip_links(goal);
    let capped: String = state.chars().take(STATE_EMBED_CAP).collect();
    let state = crate::store::links::strip_links(&capped);
    [title.trim(), goal.trim(), state.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_wiki_links() {
        assert_eq!(
            crate::store::links::strip_links("see [[infra-gitops]] now"),
            "see  now"
        );
    }

    #[test]
    fn keeps_non_key_brackets() {
        let s = "an array [[Not A Key]] and [[a-b-2]]";
        assert_eq!(
            crate::store::links::strip_links(s),
            "an array [[Not A Key]] and "
        );
    }

    #[test]
    fn document_is_key_title_body_without_tags() {
        let doc = embed_document("infra-logs", "Where logs live", "Ship to ns1.");
        assert_eq!(doc, "infra-logs\nWhere logs live\nShip to ns1.");
    }

    #[test]
    fn document_strips_links_and_omits_empty_parts() {
        let doc = embed_document(" k ", "  Only title  ", "   ");
        assert_eq!(doc, "k\nOnly title");
    }

    // The literal, not a recomputation: `projection_stale()` trusts this value to decide whether
    // the vectors were built by the current renderer, so a fingerprint that stops looking at the
    // rendered document must be a failing test, not a silent pass. Recomputing it here would
    // agree with any such mutation. Changing what a document looks like is a projection change,
    // and that already owes a re-embed: update this constant in the same commit.
    #[test]
    fn the_fingerprint_is_the_sha256_of_the_probe_document() {
        assert_eq!(
            fingerprint(),
            "80b57b7cdb9ab32c2830ee36e5feb5de0b3e09340f92467e8b85801c5843b5d1"
        );
    }
}
