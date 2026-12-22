use super::*;

#[test]
fn wire_is_a_positional_pair_table() {
    let pairs = vec![DupePair {
        key_a: "a".into(),
        title_a: "A".into(),
        key_b: "b".into(),
        title_b: "B".into(),
        distance: 0.012_345,
        class: Class::Duplicate,
        shared_identifiers: vec!["--plan".into()],
        title_jaccard: 0.5,
        same_mechanism: vec!["shared identifiers: --plan".into()],
    }];
    let wire = crate::wire::dupes::to_wire_json(&pairs).unwrap();
    assert!(wire.starts_with(
        "{\"cols\":[\"key_a\",\"title_a\",\"key_b\",\"title_b\",\"distance\",\"class\",\"shared_identifiers\",\"title_jaccard\",\"same_mechanism\"]"
    ));
    assert!(wire.contains("\"count\":1"));
    assert!(
        wire.contains("\"see_also\":\"dupes-class-is-a-body-distance-hint-not-a-verdict\""),
        "{wire}"
    );
    assert!(
        wire.contains(
            "[\"a\",\"A\",\"b\",\"B\",0.0123,\"duplicate\",[\"--plan\"],0.5,[\"shared identifiers: --plan\"]]"
        ),
        "{wire}"
    );
    assert!(
        crate::wire::dupes::to_wire_json(&[])
            .unwrap()
            .contains("\"pairs\":[]")
    );
}

#[test]
fn a_dated_series_is_never_a_duplicate_even_when_the_bodies_match() {
    let body = "offsite backup verified: 606 ids, 0 unreconstructable";
    assert_eq!(
        classify("offsite-2026-11-05", body, "offsite-2026-11-06", body),
        Class::Series
    );
    assert_eq!(
        classify(
            "alerts-2026-11-03-0538z",
            body,
            "alerts-2026-11-03-0638z",
            body
        ),
        Class::Series
    );
    assert_ne!(
        classify("offsite-2026-11-05", body, "alerts-2026-11-03-0538z", body),
        Class::Series
    );
}

#[test]
fn a_diff_that_names_its_source_is_an_artifact() {
    let body = "diff --git a/src/x.rs b/src/x.rs\n@@ -1,2 +1,3 @@\n-old\n+new\nsee commit 643eeb8";
    assert_eq!(
        classify("pr192-current-diff-1-of-4", body, "pr192-head-1-of-3", body),
        Class::Artifact
    );
}

#[test]
fn a_lesson_that_quotes_a_sha_is_not_an_artifact() {
    assert_ne!(
        classify(
            "a-lesson",
            "commit 643eeb8 taught me that a gate must have a door.",
            "another-lesson",
            "commit 643eeb8 taught me that a gate must have a door."
        ),
        Class::Artifact
    );
}

#[test]
fn a_capture_beside_the_lesson_that_carries_it_is_an_artifact() {
    let capture = "```text\nerror: the gate refused\ncommit 643eeb8\n```\n";
    let lesson = format!(
        "{capture}\nThe lesson: read the log before inventing a cause.\n\
         A cache push is not a test.\n\
         A re-run that claims a cause is indistinguishable from a fix.\n"
    );
    assert!(is_artifact("pr192-gate-log", capture));
    assert!(
        !is_artifact("a-lesson", &lesson),
        "the lesson is mostly prose, so it is not itself a capture"
    );
    assert_eq!(
        classify("pr192-gate-log", capture, "a-lesson", &lesson),
        Class::Artifact
    );
}

#[test]
fn hex_shaped_words_are_not_addresses() {
    assert!(!has_sha("defaced accede"));
    assert!(!has_sha("the id is 1234567"), "a number is not an address");
    assert!(has_sha("see 643eeb8"), "a mixed-alphabet short SHA is one");
    assert!(has_sha(&"a1".repeat(20)), "a full 40-char SHA is one");
}

#[test]
fn key_markers_do_not_slice_through_a_char_boundary() {
    assert_eq!(key_marker("héllo-☃z"), None);
    assert_eq!(key_marker("日本-0538z"), Some(Marker::Clock));
    assert_eq!(key_marker("offsite-2026-11-05"), Some(Marker::Day));
}

#[test]
fn the_plan_table_names_the_keeper_and_the_refusals() {
    let plan = MergePlan {
        steps: vec![PlanEntry {
            keep: "keeper".into(),
            absorb: "loser".into(),
            reason: "more reads (9 vs 2 visits)".into(),
        }],
        refused: vec![Refusal {
            key_a: "offsite-2026-11-05".into(),
            key_b: "offsite-2026-11-06".into(),
            class: Class::Series,
            reason: "a dated series".into(),
        }],
    };
    let wire = crate::wire::dupes::plan_to_wire_json(&plan).unwrap();
    assert!(wire.contains("\"count\":1"), "{wire}");
    assert!(
        wire.contains("\"see_also\":\"dupes-class-is-a-body-distance-hint-not-a-verdict\""),
        "{wire}"
    );
    assert!(
        wire.contains("[\"keeper\",\"loser\",\"more reads (9 vs 2 visits)\"]"),
        "{wire}"
    );
    assert!(wire.contains("\"refused_count\":1"), "{wire}");
    assert!(wire.contains("\"series\""), "{wire}");
}
