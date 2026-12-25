use ellmephant::config::Paths;
use ellmephant::db;
use ellmephant::store::record::{self, Filter, NewRecord};

const NOW: &str = "2026-12-15 12:00:00";

fn store() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open store");
    (dir, conn)
}

fn append(
    conn: &rusqlite::Connection,
    source: &str,
    summary: &str,
    trace: Option<&str>,
    status: Option<&str>,
) -> i64 {
    record::append(
        conn,
        &NewRecord {
            source,
            kind: "run",
            level: None,
            status,
            summary,
            detail: Some("evidence"),
            payload: None,
            subject: None,
            trace_id: trace,
            dedupe_key: None,
            actor: Some("tester"),
            promoted_to: None,
            keep_until: None,
        },
        NOW,
    )
    .expect("append")
    .0
}

#[test]
fn a_record_never_enters_memory_search_or_the_graph() {
    let (_dir, conn) = store();
    append(
        &conn,
        "pr-watch",
        "xylophoneunique checked three repos",
        None,
        Some("ok"),
    );

    let memories: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory", [], |r| r.get(0))
        .unwrap();
    let edges: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_link", [], |r| r.get(0))
        .unwrap();
    let mem_fts: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_fts WHERE memory_fts MATCH 'xylophoneunique'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((memories, edges, mem_fts), (0, 0, 0));

    let found = record::search(&conn, "xylophoneunique", 10, false, false, NOW).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].detail, None, "detail is omitted unless asked");
    let with_detail = record::search(&conn, "evidence", 10, true, false, NOW).unwrap();
    assert_eq!(with_detail[0].detail.as_deref(), Some("evidence"));
}

#[test]
fn close_refuses_an_unknown_trace_and_closes_a_real_one() {
    let (_dir, conn) = store();
    let err = record::close(&conn, "no-such-trace", "resolved", Some("tester"), NOW).unwrap_err();
    assert!(format!("{err}").contains("no records on trace"), "{err}");

    append(&conn, "dispatch", "started", Some("tr-1"), Some("firing"));
    let id = record::close(&conn, "tr-1", "finished", Some("tester"), NOW).unwrap();
    assert!(id > 0);
    let rows = record::list(
        &conn,
        &Filter {
            trace_id: Some("tr-1"),
            limit: 10,
            include_detail: false,
            include_expired: true,
            ..Default::default()
        },
        NOW,
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].kind, "resolved");
    assert_eq!(rows[0].status.as_deref(), Some("resolved"));
}

#[test]
fn digest_reports_the_hold_when_it_returns_zero() {
    let (_dir, conn) = store();
    append(
        &conn,
        "recess",
        "still firing",
        Some("live"),
        Some("firing"),
    );
    let report = record::digest(&conn, 200, 86_400, NOW).unwrap();
    assert_eq!(report.consumed, 0);
    assert_eq!(report.held_rows, 1);
    assert_eq!(report.held_traces, 1);
    assert_eq!(report.oldest_held.as_deref(), Some(NOW));

    // Once the trace is closed, the same digest drains it.
    record::close(&conn, "live", "done", Some("tester"), NOW).unwrap();
    let report = record::digest(&conn, 200, 86_400, NOW).unwrap();
    assert_eq!(report.consumed, 2);
    assert_eq!(report.held_rows, 0);
    assert_eq!(report.held_traces, 0);

    let (count, _) = record::prune(&conn, false, NOW).unwrap();
    assert_eq!(count, 2, "dry run counts both rows");
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 2, "dry run deletes nothing");
    let (count, _) = record::prune(&conn, true, NOW).unwrap();
    assert_eq!(count, 2);
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn observations_are_latest_wins_and_expire() {
    let (_dir, conn) = store();
    let observe = |value: &str, at: &str, keep: Option<&str>| {
        record::observe(
            &conn,
            &record::Observation {
                source: "deploy",
                subject: "brain/image",
                value,
                detail: None,
                keep_until: keep,
                dedupe_key: None,
                actor: Some("tester"),
            },
            at,
        )
        .unwrap();
    };
    observe(
        "dev.199",
        "2026-12-15 10:00:00",
        Some("2026-12-16 00:00:00"),
    );
    observe(
        "dev.200",
        "2026-12-15 11:00:00",
        Some("2026-12-16 00:00:00"),
    );

    let got = record::latest(&conn, Some("deploy"), Some("brain/image"), 10, NOW).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].summary, "dev.200");
    assert_eq!(got[0].observed_at.as_deref(), Some("2026-12-15 11:00:00"));

    let after = "2026-12-16 00:00:01";
    assert!(
        record::latest(&conn, None, None, 10, after)
            .unwrap()
            .is_empty()
    );
    let listed = record::list(
        &conn,
        &Filter {
            limit: 10,
            include_detail: false,
            include_expired: false,
            ..Default::default()
        },
        after,
    )
    .unwrap();
    assert!(
        listed.is_empty(),
        "expired observations are hidden by default"
    );
    assert!(
        record::search(&conn, "brain", 10, false, false, after)
            .unwrap()
            .is_empty(),
        "search hides expired observations by default"
    );
    assert_eq!(
        record::search(&conn, "brain", 10, false, true, after)
            .unwrap()
            .len(),
        2,
        "search sees expired observations when asked"
    );
    let (count, _) = record::prune(&conn, true, after).unwrap();
    assert_eq!(count, 2, "expired observations are prunable");
}

#[test]
fn an_observation_value_error_names_value() {
    let (_dir, conn) = store();
    let err = record::observe(
        &conn,
        &record::Observation {
            source: "task",
            subject: "subject",
            value: "two\nlines",
            detail: None,
            keep_until: None,
            dedupe_key: None,
            actor: None,
        },
        NOW,
    )
    .expect_err("refused");
    let msg = format!("{err}");
    assert!(msg.contains("`value`"), "{msg}");
    assert!(!msg.contains("`summary`"), "{msg}");
}

#[test]
fn observation_defaults_to_a_seven_day_ttl() {
    let (_dir, conn) = store();
    record::observe(
        &conn,
        &record::Observation {
            source: "task",
            subject: "subject",
            value: "value",
            detail: None,
            keep_until: None,
            dedupe_key: None,
            actor: None,
        },
        NOW,
    )
    .unwrap();
    let keep: String = conn
        .query_row("SELECT keep_until FROM record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(keep, "2026-12-22 12:00:00");
}
