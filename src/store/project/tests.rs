use super::*;

#[test]
fn normalize_key_strips_markers_and_slugs() {
    assert_eq!(normalize_key("chronos"), "chronos");
    assert_eq!(normalize_key(" Chronos "), "chronos");
    assert_eq!(normalize_key("prj:chronos"), "chronos");
    assert_eq!(
        normalize_key("prj-chronos"),
        "chronos",
        "the legacy spelling is accepted on input"
    );
    assert_eq!(normalize_key("prj sessions"), "prj-sessions");
    assert_eq!(normalize_key("  Deep Work  "), "deep-work");
}

#[test]
fn choice_defaults_and_rejects() {
    assert_eq!(choice("", STATUSES, "todo", "status").unwrap(), "todo");
    assert_eq!(
        choice(" active ", STATUSES, "todo", "status").unwrap(),
        "active"
    );
    let err = choice("nope", STATUSES, "todo", "status").unwrap_err();
    assert!(format!("{err}").contains("unknown status"), "{err}");
}

#[test]
fn hydrate_parses_its_three_levels_and_refuses_junk() {
    assert_eq!(Hydrate::parse("").unwrap(), Hydrate::None);
    assert_eq!(Hydrate::parse(" none ").unwrap(), Hydrate::None);
    assert_eq!(Hydrate::parse("SNIPPET").unwrap(), Hydrate::Snippet);
    assert_eq!(Hydrate::parse("full").unwrap(), Hydrate::Full);
    let err = Hydrate::parse("lots").unwrap_err();
    assert!(format!("{err}").contains("unknown hydrate"), "{err}");
}

#[test]
fn preload_codec_keeps_order_and_drops_noise() {
    let keys = vec![
        "boot-note".to_string(),
        "  Chronos Rules ".to_string(),
        "boot-note".to_string(),
        String::new(),
        "   ".to_string(),
    ];
    assert_eq!(encode_preload(&keys).unwrap(), "boot-note,chronos-rules");
    assert_eq!(encode_preload(&[]).unwrap(), "");
    assert!(
        encode_preload(&["prj:chronos".to_string()]).is_err(),
        "a project marker is not a memory key"
    );
    assert_eq!(decode_preload(""), Vec::<String>::new());
    assert_eq!(
        decode_preload("a,b"),
        vec!["a".to_string(), "b".to_string()]
    );
}

#[test]
fn owner_codec_keeps_names_free_and_stores_a_canonical_set() {
    assert_eq!(
        encode_owners(&["Wile E. Coyote".to_string()]).unwrap(),
        "Wile E. Coyote"
    );
    assert_eq!(
        encode_owners(&["James".to_string(), "Cline".to_string()]).unwrap(),
        "Cline,James"
    );
    assert_eq!(
        encode_owners(&["James".to_string(), "james".to_string()]).unwrap(),
        "James",
        "one person, one entry"
    );
    assert_eq!(
        encode_owners(&["".to_string(), "  ".to_string()]).unwrap(),
        ""
    );
    assert_eq!(
        encode_owners(&[]).unwrap(),
        "",
        "no owner recorded is an honest answer"
    );
    assert_eq!(
        decode_owners("Cline,James"),
        vec!["Cline".to_string(), "James".to_string()]
    );
    assert!(decode_owners("").is_empty());
}

#[test]
fn a_comma_in_an_owner_name_is_refused() {
    let err = encode_owners(&["Smith, John".to_string()]).unwrap_err();
    assert!(format!("{err}").contains("comma"), "{err}");
    assert_eq!(
        decode_owners("Smith,John"),
        vec!["Smith".to_string(), "John".to_string()],
        "the legacy stored form can only read back trimmed -- the fix is to never write it"
    );
}

#[test]
fn iso_dates_are_shape_checked() {
    assert!(is_iso_date("2026-10-15"));
    assert!(
        is_iso_date("2026-10-15 09:30:00"),
        "the shape datetime('now') writes"
    );
    assert!(!is_iso_date("2026-1-5"), "no zero padding, no lexical sort");
    assert!(!is_iso_date("15/10/2026"));
    assert!(
        !is_iso_date("2026-10-15T09:30:00"),
        "the stored form is the SQL one"
    );
    assert!(!is_iso_date("yesterday"));
    assert!(!is_iso_date(""));
    assert_eq!(
        date_field(" 2026-10-15 ", "start_date").unwrap(),
        "2026-10-15",
        "trimmed"
    );
    assert_eq!(
        date_field("", "start_date").unwrap(),
        "",
        "empty is 'not said'"
    );
    let err = date_field("Sept 3", "start_date").unwrap_err();
    assert!(format!("{err}").contains("ISO date"), "{err}");
}
