use super::*;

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
fn the_old_project_marker_is_no_longer_a_link_target() {
    assert_eq!(
        extract_links("[[sessions]] and [[prj:sessions]]"),
        vec![(Kind::Memory, "sessions".to_string())]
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
        "a colon is not part of a slug token"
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
fn strip_active_tokens_replaces_prose_with_key_and_leaves_code_untouched() {
    let (out, n) = strip_active_tokens("see [[old]] and `[[old]]` too");
    assert_eq!(out, "see old and `[[old]]` too");
    assert_eq!(n, 1);
    assert!(verify_strip("see [[old]] and `[[old]]` too", &out));
    assert!(!verify_strip(
        "see [[old]] and `[[old]]` too",
        "see old and `[[old]]` changed"
    ));
}

#[test]
fn why_validation_refuses_empty_long_newline_and_bare_placeholders() {
    assert!(validate_why("extends").is_ok());
    for bad in [
        "", "  ", "see", "See Also", "RELATED", "similar", "link", "links",
    ] {
        assert!(validate_why(bad).is_err(), "{bad:?}");
    }
    assert!(validate_why("one\nline").is_err());
    assert!(validate_why(&"x".repeat(121)).is_err());
    assert_eq!(validate_why(&"x".repeat(120)).unwrap().len(), 120);
}
