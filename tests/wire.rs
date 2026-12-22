//! Wire-layer regression tests: the `{cols, rows}` envelopes keep their exact field order and
//! optional fragments, and every identifier/predicate is escaped structurally by serde.

use ellmephant::search::{Bundle, Hit, Neighbor, SearchMeta, Via};
use ellmephant::store::Memory;
use ellmephant::store::audience::{Reader, ReportScope};
use ellmephant::store::dupes::{Class, DupePair, MergePlan, PlanEntry, Refusal};
use ellmephant::store::garbage::{
    self, Components, Evidence, Report as GarbageReport, Row as GarbageRow,
};
use ellmephant::store::links::{Audit, Backlink, DanglingEdge, Kind, Rel};
use ellmephant::store::project::{Project, Ref, View};
use ellmephant::store::style::{self, Report as StyleReport, Row as StyleRow, StyleMetrics};
use ellmephant::wire::search::{Field, Fields};

fn scope_info() -> ReportScope {
    ReportScope::with_rows(&Reader::anonymous(), 0)
}

fn styled_report(
    scope: &'static str,
    scope_note: &'static str,
    rows: Vec<StyleRow>,
) -> StyleReport {
    StyleReport {
        scope,
        scope_note,
        scope_info: scope_info(),
        total: rows.len(),
        returned: rows.len(),
        limit: style::DEFAULT_LIMIT,
        skipped_identity: 0,
        rows,
    }
}

fn garbage_report(
    scope: &'static str,
    scope_note: &'static str,
    rows: Vec<GarbageRow>,
) -> GarbageReport {
    GarbageReport {
        scope,
        scope_note,
        scope_info: scope_info(),
        total: rows.len(),
        returned: rows.len(),
        limit: garbage::DEFAULT_LIMIT,
        include_protected: false,
        include_text_classes: false,
        rows,
    }
}

#[test]
fn search_envelope_keeps_field_order_and_optional_fragments() {
    let empty = Bundle::default();
    let key_only = Fields::key_only();
    assert_eq!(
        ellmephant::wire::search::to_wire_json(&empty, &key_only).unwrap(),
        r#"{"cols":["key","via"],"hits":[]}"#
    );

    let bundle = Bundle {
        semantic: Some(vec![]),
        lexical: Some(vec![]),
        hits: vec![Hit {
            id: 1,
            key: "k".into(),
            title: "T".into(),
            tags: vec![],
            chars: 3,
            via: Via::Semantic,
            distance: None,
            score: None,
            superseded_by: None,
            usage: None,
        }],
        neighbors: vec![],
        search: Some(SearchMeta {
            max_distance: Some(0.5),
            semantic_candidates: 2,
            lexical_candidates: 1,
            predicates: vec!["key".into()],
            truncated: true,
            total: Some(5),
        }),
    };
    assert_eq!(
        ellmephant::wire::search::to_wire_json(&bundle, &key_only).unwrap(),
        concat!(
            r#"{"cols":["key","via"],"hits":["#,
            "\n",
            r#"["k","semantic"]"#,
            "\n",
            r#"],"semantic":[],"lexical":[],"search":{"max_distance":0.5,"#,
            r#""semantic_candidates":2,"lexical_candidates":1,"predicates":["key"],"#,
            r#""truncated":true,"total":5}}"#
        )
    );

    let plain = Bundle {
        search: Some(SearchMeta {
            max_distance: None,
            semantic_candidates: 0,
            lexical_candidates: 0,
            predicates: vec![],
            truncated: false,
            total: None,
        }),
        ..Bundle::default()
    };
    assert!(ellmephant::wire::search::to_wire_json(&plain, &key_only).is_ok());
    let wire = ellmephant::wire::search::to_wire_json(&plain, &key_only).unwrap();
    assert!(!wire.contains("truncated"), "{wire}");
    assert!(!wire.contains("\"total\""), "{wire}");
    assert!(
        wire.contains(r#""search":{"max_distance":null,"semantic_candidates":0,"lexical_candidates":0,"predicates":[]}"#),
        "{wire}"
    );
}

#[test]
fn style_and_garbage_envelopes_keep_field_order() {
    let style = styled_report("visible", "note", vec![]);
    assert_eq!(
        ellmephant::wire::style::to_wire_json(&style).unwrap(),
        concat!(
            r#"{"scope":"visible","scope_note":"note","scope_info":{"reader":"anonymous","sees_all":false,"rows":0,"statement":"over the 0 rows you can see"},"total":0,"returned":0,"limit":50,"#,
            r#""skipped_identity":0,"cols":["key","title","score","reasons","metrics"],"rows":[]}"#
        )
    );

    let garbage = garbage_report("visible", "note", vec![]);
    assert_eq!(
        ellmephant::wire::garbage::to_wire_json(&garbage).unwrap(),
        concat!(
            r#"{"scope":"visible","scope_note":"note","scope_info":{"reader":"anonymous","sees_all":false,"rows":0,"statement":"over the 0 rows you can see"},"total":0,"returned":0,"limit":50,"#,
            r#""include_protected":false,"include_text_classes":false,"cols":["class","key","#,
            r#""title","score","reason","likely_verb","components","evidence"],"rows":[]}"#
        )
    );
}

#[test]
fn links_envelopes_keep_field_order_and_omit_withheld() {
    let audit = Audit {
        scope_info: scope_info(),
        dangling: vec![],
        withheld: None,
    };
    assert_eq!(
        ellmephant::wire::links::dangling_to_wire_json(&audit).unwrap(),
        r#"{"cols":["from","to","to_type","rel"],"scope_info":{"reader":"anonymous","sees_all":false,"rows":0,"statement":"over the 0 rows you can see"},"targets":0,"dangling":[]}"#
    );

    let audit = Audit {
        scope_info: scope_info(),
        dangling: vec![],
        withheld: Some(vec![]),
    };
    assert_eq!(
        ellmephant::wire::links::dangling_to_wire_json(&audit).unwrap(),
        concat!(
            r#"{"cols":["from","to","to_type","rel"],"scope_info":{"reader":"anonymous","sees_all":false,"rows":0,"statement":"over the 0 rows you can see"},"targets":0,"dangling":[],"#,
            r#""withheld":[],"withheld_targets":0}"#
        )
    );

    let rows = vec![Backlink {
        key: "a".into(),
        title: "A".into(),
    }];
    assert_eq!(
        ellmephant::wire::links::backlinks_to_wire_json(&rows).unwrap(),
        "{\"cols\":[\"key\",\"title\"],\"backlinks\":[\n[\"a\",\"A\"]\n]}"
    );
}

#[test]
fn project_envelopes_keep_field_order_and_optional_bodies() {
    let list = ellmephant::wire::project::list_to_wire_json(&[]).unwrap();
    assert_eq!(
        list,
        concat!(
            r#"{"cols":["key","status","owner","tags","title","goal","start_date","#,
            r#""end_date"],"projects":[]}"#
        )
    );

    let project = Project {
        key: "p".into(),
        title: "P".into(),
        ..Default::default()
    };
    let view = View {
        project: project.clone(),
        preload: vec![Ref {
            key: "a".into(),
            title: Some("A".into()),
            body: None,
        }],
    };
    let wire = ellmephant::wire::project::view_to_wire_json(&view).unwrap();
    assert_eq!(
        wire,
        format!(
            concat!(
                r#"{{"project":{},"preload":{{"cols":["key","title"],"rows":["#,
                "\n",
                r#"["a","A"]"#,
                "\n",
                r#"]}}}}"#
            ),
            serde_json::to_string(&project).unwrap()
        )
    );
    assert!(!wire.contains("bodies"), "{wire}");

    let view = View {
        project,
        preload: vec![Ref {
            key: "a".into(),
            title: Some("A".into()),
            body: Some("alpha".into()),
        }],
    };
    let wire = ellmephant::wire::project::view_to_wire_json(&view).unwrap();
    assert!(
        wire.ends_with(concat!(
            r#","bodies":{"cols":["key","body"],"rows":["#,
            "\n",
            r#"["a","alpha"]"#,
            "\n",
            r#"]}}"#
        )),
        "{wire}"
    );
}

#[test]
fn dupes_envelopes_keep_field_order() {
    let plan = MergePlan::default();
    assert_eq!(
        ellmephant::wire::dupes::plan_to_wire_json(&plan).unwrap(),
        concat!(
            r#"{"cols":["keep","absorb","reason"],"count":0,"plan":[],"#,
            r#""refused_cols":["key_a","key_b","class","reason"],"refused_count":0,"#,
            r#""refused":[],"see_also":"dupes-class-is-a-body-distance-hint-not-a-verdict"}"#
        )
    );
    assert_eq!(
        ellmephant::wire::dupes::to_wire_json(&[]).unwrap(),
        concat!(
            r#"{"cols":["key_a","title_a","key_b","title_b","distance","class","shared_identifiers","title_jaccard","same_mechanism"],"count":0,"#,
            r#""pairs":[],"see_also":"dupes-class-is-a-body-distance-hint-not-a-verdict"}"#
        )
    );
}

#[test]
fn search_quotes_and_control_chars_in_predicates_and_rows_are_escaped() {
    let weird = "quote\" backslash\\ newline\n tab\t ctrl\u{1}";
    let bundle = Bundle {
        semantic: Some(vec![]),
        lexical: Some(vec![]),
        hits: vec![Hit {
            id: 1,
            key: weird.into(),
            title: weird.into(),
            tags: vec![weird.into()],
            chars: 1,
            via: Via::Listing,
            distance: Some(0.123_456),
            score: None,
            superseded_by: None,
            usage: None,
        }],
        neighbors: vec![Neighbor {
            hop: 2,
            via: weird.into(),
            memory: Memory {
                key: TryInto::<ellmephant::names::Key>::try_into("weird-key").unwrap(),
                title: weird.into(),
                body: weird.into(),
                tags: vec![weird.into()],
                ..Default::default()
            },
        }],
        search: Some(SearchMeta {
            max_distance: Some(0.5),
            semantic_candidates: 1,
            lexical_candidates: 1,
            predicates: vec![weird.into(), "predicate\"x".into()],
            truncated: false,
            total: Some(1),
        }),
    };
    let fields = Fields::selection([Field::Title, Field::Tags, Field::Distance]);
    let wire = ellmephant::wire::search::to_wire_json(&bundle, &fields).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).expect("valid json");
    assert_eq!(
        value["search"]["predicates"],
        serde_json::json!([weird, "predicate\"x"])
    );
    assert_eq!(
        value["hits"][0],
        serde_json::json!([weird, "listing", weird, [weird], 0.1235])
    );
    assert_eq!(value["neighbors"]["rows"][0][4], serde_json::json!([weird]));
    assert_eq!(value["semantic"], serde_json::json!([]));
    assert_eq!(value["lexical"], serde_json::json!([]));
    // Embedded newlines in values must not break the one-row-per-line layout.
    assert_eq!(wire.lines().count(), 5, "{wire}");
}

#[test]
fn scope_and_identifier_quotes_are_escaped_in_style_and_garbage() {
    const WEIRD: &str = "scope\"x\nctrl\u{1}";
    let weird = WEIRD;
    let scope = WEIRD;
    let report = styled_report(
        scope,
        scope,
        vec![StyleRow {
            key: weird.into(),
            title: weird.into(),
            score: 7,
            reasons: vec!["filler"],
            metrics: StyleMetrics {
                tokens: 1,
                prose: 1,
                stopwords: 0,
                glue: 0.0,
                filler: 1,
                bold: 0,
                headers: 0,
            },
        }],
    );
    let wire = ellmephant::wire::style::to_wire_json(&report).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).expect("valid json");
    assert_eq!(value["scope"], serde_json::json!(weird));
    assert_eq!(value["scope_note"], serde_json::json!(weird));
    assert_eq!(value["rows"][0][0], serde_json::json!(weird));
    assert_eq!(value["rows"][0][1], serde_json::json!(weird));

    let report = garbage_report(
        scope,
        scope,
        vec![GarbageRow {
            class: "orphan",
            key: weird.into(),
            title: weird.into(),
            score: 60.0,
            components: Components::default(),
            reason: weird.into(),
            likely_verb: "delete",
            evidence: Some(Evidence {
                in_links: 0,
                out_links: 0,
                votes: 0,
                visits: 0,
                versions: 0,
                age_days: 30,
                in_preload: false,
                degree: 0,
            }),
        }],
    );
    let wire = ellmephant::wire::garbage::to_wire_json(&report).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).expect("valid json");
    assert_eq!(value["scope"], serde_json::json!(weird));
    assert_eq!(value["scope_note"], serde_json::json!(weird));
    assert_eq!(value["rows"][0][1], serde_json::json!(weird));
    assert_eq!(value["rows"][0][4], serde_json::json!(weird));
}

#[test]
fn identifier_quotes_are_escaped_in_links_projects_and_dupes() {
    let weird = "k\"ey\nline\u{1}";
    let audit = Audit {
        scope_info: scope_info(),
        dangling: vec![DanglingEdge {
            from_key: weird.into(),
            to_key: weird.into(),
            to_type: Kind::Memory,
            rel: Rel::See,
        }],
        withheld: None,
    };
    let wire = ellmephant::wire::links::dangling_to_wire_json(&audit).unwrap();
    let value: serde_json::Value = serde_json::from_str(&wire).expect("valid json");
    assert_eq!(value["dangling"][0][0], serde_json::json!(weird));
    assert_eq!(value["dangling"][0][1], serde_json::json!(weird));

    let rows = vec![Backlink {
        key: weird.into(),
        title: weird.into(),
    }];
    let value: serde_json::Value =
        serde_json::from_str(&ellmephant::wire::links::backlinks_to_wire_json(&rows).unwrap())
            .expect("valid json");
    assert_eq!(value["backlinks"][0][0], serde_json::json!(weird));

    let projects = vec![Project {
        key: weird.into(),
        title: weird.into(),
        goal: weird.into(),
        ..Default::default()
    }];
    let value: serde_json::Value =
        serde_json::from_str(&ellmephant::wire::project::list_to_wire_json(&projects).unwrap())
            .expect("valid json");
    assert_eq!(value["projects"][0][0], serde_json::json!(weird));
    assert_eq!(value["projects"][0][4], serde_json::json!(weird));
    assert_eq!(value["projects"][0][5], serde_json::json!(weird));

    let pairs = vec![DupePair {
        key_a: weird.into(),
        title_a: weird.into(),
        key_b: weird.into(),
        title_b: weird.into(),
        distance: 0.012_345,
        class: Class::Artifact,
        shared_identifiers: vec![weird.into()],
        title_jaccard: 0.0,
        same_mechanism: vec![weird.into()],
    }];
    let value: serde_json::Value =
        serde_json::from_str(&ellmephant::wire::dupes::to_wire_json(&pairs).unwrap())
            .expect("valid json");
    assert_eq!(value["pairs"][0][0], serde_json::json!(weird));
    assert_eq!(value["pairs"][0][1], serde_json::json!(weird));
    assert_eq!(value["pairs"][0][4], serde_json::json!(0.0123));
    assert_eq!(value["pairs"][0][5], serde_json::json!("artifact"));
    assert_eq!(value["pairs"][0][6][0], serde_json::json!(weird));
    assert_eq!(value["pairs"][0][7], serde_json::json!(0.0));
    assert_eq!(value["pairs"][0][8][0], serde_json::json!(weird));

    let plan = MergePlan {
        steps: vec![PlanEntry {
            keep: weird.into(),
            absorb: weird.into(),
            reason: weird.into(),
        }],
        refused: vec![Refusal {
            key_a: weird.into(),
            key_b: weird.into(),
            class: Class::Series,
            reason: weird.into(),
        }],
    };
    let value: serde_json::Value =
        serde_json::from_str(&ellmephant::wire::dupes::plan_to_wire_json(&plan).unwrap())
            .expect("valid json");
    assert_eq!(value["plan"][0][0], serde_json::json!(weird));
    assert_eq!(value["plan"][0][2], serde_json::json!(weird));
    assert_eq!(value["refused"][0][0], serde_json::json!(weird));
    assert_eq!(value["refused"][0][3], serde_json::json!(weird));
}
