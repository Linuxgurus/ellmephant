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
            from_type: Kind::Memory,
        },
        Backlink {
            key: "b".into(),
            title: "B".into(),
            from_type: Kind::Project,
        },
    ];
    let wire = crate::wire::links::backlinks_to_wire_json(&rows).unwrap();
    let v: serde_json::Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(v["cols"], serde_json::json!(["key", "title", "from_type"]));
    assert_eq!(v["backlinks"][0], serde_json::json!(["a", "A", "memory"]));
    assert_eq!(v["backlinks"][1], serde_json::json!(["b", "B", "project"]));
    assert!(!wire.contains("\"key\":"), "no per-row keys: {wire}");
    assert_eq!(wire.lines().count(), 4, "scannable rows: {wire}");
}
