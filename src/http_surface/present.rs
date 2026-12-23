use super::*;

pub trait Present {
    fn json(&self) -> String;
    fn text(&self) -> String;
}

pub fn present<T: Present>(status: StatusCode, json: bool, value: &T) -> ApiResult<Response> {
    render(status, json, value.json(), value.text())
}

pub struct MemoryCard<'a> {
    pub mem: &'a store::Memory,
    pub relation: Option<&'a str>,
    pub version: Option<i64>,
}

impl Present for MemoryCard<'_> {
    fn json(&self) -> String {
        let mut value = serde_json::to_value(self.mem).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = value.as_object_mut() {
            if let Some(n) = self.version {
                obj.insert("version".to_string(), serde_json::json!(n));
            }
            obj.insert("_nudge".to_string(), serde_json::json!(GET_NUDGE));
            if let Some(walk) = self.relation {
                obj.insert("owner_relation".to_string(), serde_json::json!(walk));
            }
        }
        value.to_string()
    }

    fn text(&self) -> String {
        memory_text(self.mem, self.relation)
    }
}

pub struct Table {
    label: String,
    wire: String,
}

impl Table {
    pub fn new(label: impl Into<String>, wire: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            wire: wire.into(),
        }
    }
}

impl Present for Table {
    fn json(&self) -> String {
        self.wire.clone()
    }

    fn text(&self) -> String {
        list_text(&self.label, &self.wire)
    }
}

pub struct Viewed<'a, T> {
    value: &'a T,
    text: fn(&T) -> String,
}

pub fn viewed<'a, T: serde::Serialize>(value: &'a T, text: fn(&T) -> String) -> Viewed<'a, T> {
    Viewed { value, text }
}

impl<T: serde::Serialize> Present for Viewed<'_, T> {
    fn json(&self) -> String {
        serde_json::to_string(self.value).unwrap_or_else(|_| "{}".into())
    }

    fn text(&self) -> String {
        (self.text)(self.value)
    }
}

pub struct Report<T> {
    value: T,
    json: fn(&T) -> String,
    text: fn(&T) -> String,
}

pub fn report<T>(value: T, json: fn(&T) -> String, text: fn(&T) -> String) -> Report<T> {
    Report { value, json, text }
}

impl<T> Present for Report<T> {
    fn json(&self) -> String {
        (self.json)(&self.value)
    }

    fn text(&self) -> String {
        (self.text)(&self.value)
    }
}

pub(super) fn list_text(label: &str, wire: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(wire) else {
        return wire.to_string();
    };
    match first_table(&value) {
        Some(rows) => {
            let mut out = String::new();
            if let Some(statement) = value
                .get("scope_info")
                .and_then(|s| s.get("statement"))
                .and_then(|s| s.as_str())
            {
                out.push_str(&format!("scope — {statement}\n"));
            }
            out.push_str(&format!("{label} — {} row(s)\n", rows.len()));
            for row in rows {
                let cells: Vec<String> = row
                    .as_array()
                    .map(|cells| cells.iter().map(cell).collect())
                    .unwrap_or_default();
                out.push_str("  ");
                out.push_str(&cells.join("  "));
                out.push('\n');
            }
            out
        }
        None => wire.to_string(),
    }
}

pub(super) fn first_table(value: &serde_json::Value) -> Option<Vec<serde_json::Value>> {
    let obj = value.as_object()?;
    if obj.contains_key("cols") {
        for (key, v) in obj {
            if key == "cols" {
                continue;
            }
            if let Some(rows) = v.as_array()
                && rows.iter().all(|r| r.is_array())
            {
                return Some(rows.clone());
            }
        }
    }
    for v in obj.values() {
        if let Some(rows) = first_table(v) {
            return Some(rows);
        }
    }
    None
}

pub(super) fn cell(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items.iter().map(cell).collect::<Vec<_>>().join(","),
        serde_json::Value::Null => "-".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn stats_text(s: &store::stats::Stats) -> String {
    let counted = |visible: i64, total: Option<i64>| match total {
        Some(total) => format!("{visible} visible (of {total})"),
        None => visible.to_string(),
    };
    let mut out = format!(
        "ellmephant store — {} memories, {} bytes on disk\n",
        counted(s.memories, s.memories_total),
        s.db_bytes
    );
    let total_tags: Option<&Vec<(String, i64)>> = s.top_tags_total.as_ref();
    let top_tags: Vec<String> = s
        .top_tags
        .iter()
        .map(|(tag, count)| {
            let total = total_tags
                .and_then(|all| all.iter().find(|(name, _)| name == tag))
                .map(|(_, total)| *total);
            counted(*count, total)
        })
        .collect();
    let rows: Vec<(String, String)> = vec![
        (
            "scope".to_string(),
            format!(
                "{} (sees_all: {}), over the {} rows you can see",
                s.scope.reader, s.scope.sees_all, s.memories
            ),
        ),
        ("projects".to_string(), s.projects.to_string()),
        (
            "body chars".to_string(),
            counted(s.body_chars, s.body_chars_total),
        ),
        (
            "distinct tags".to_string(),
            counted(s.distinct_tags, s.distinct_tags_total),
        ),
        (
            "tagged".to_string(),
            format!(
                "{} / {} memories",
                counted(s.tagged, s.tagged_total),
                counted(s.memories, s.memories_total)
            ),
        ),
        (
            "untagged".to_string(),
            counted(s.untagged, s.untagged_total),
        ),
        ("link edges".to_string(), counted(s.edges, s.edges_total)),
        ("linked".to_string(), counted(s.linked, s.linked_total)),
        (
            "cited edges".to_string(),
            format!(
                "{} (+{} tail, {} unresolved)",
                counted(s.cited_total, s.cited_total_total),
                counted(s.cited_tail, s.cited_tail_total),
                counted(s.cited_unresolved, s.cited_unresolved_total)
            ),
        ),
        (
            "cited dist".to_string(),
            match &s.cited_distribution_total {
                Some(total) => format!(
                    "0:{} 1:{} 2-5:{} 6+:{} (of 0:{} 1:{} 2-5:{} 6+:{})",
                    s.cited_distribution.zero,
                    s.cited_distribution.one,
                    s.cited_distribution.two_to_five,
                    s.cited_distribution.six_plus,
                    total.zero,
                    total.one,
                    total.two_to_five,
                    total.six_plus
                ),
                None => format!(
                    "0:{} 1:{} 2-5:{} 6+:{}",
                    s.cited_distribution.zero,
                    s.cited_distribution.one,
                    s.cited_distribution.two_to_five,
                    s.cited_distribution.six_plus
                ),
            },
        ),
        ("orphans".to_string(), counted(s.orphans, s.orphans_total)),
        (
            "dangling".to_string(),
            counted(s.dangling, s.dangling_total),
        ),
        ("commons".to_string(), counted(s.commons, s.commons_total)),
        (
            "unattributed".to_string(),
            match s.unattributed {
                0 if s.unattributed_total.is_none() => "0".to_string(),
                n => match s.unattributed_total {
                    Some(total) => format!(
                        "{} (lost-owner anomalies — owner IS NULL; adopt them)",
                        counted(n, Some(total))
                    ),
                    None => format!("{n} (lost-owner anomalies — owner IS NULL; adopt them)"),
                },
            },
        ),
        (
            "visits".to_string(),
            counted(s.visits_total, s.visits_total_total),
        ),
        (
            "useful".to_string(),
            counted(s.useful_total, s.useful_total_total),
        ),
        (
            "versions".to_string(),
            format!(
                "{} row(s), {} bytes, {} of a deleted key; word index {} row(s), {} bytes",
                counted(s.versions, s.versions_total),
                counted(s.version_bytes, s.version_bytes_total),
                s.version_orphans,
                s.version_fts_rows,
                s.version_fts_bytes
            ),
        ),
        (
            "expiring 7d".to_string(),
            counted(s.expiring_7d, s.expiring_7d_total),
        ),
        ("expired".to_string(), s.expired_unswept.to_string()),
        (
            "recheck due".to_string(),
            counted(s.recheck_due, s.recheck_due_total),
        ),
        (
            "encode queue".to_string(),
            match s.encode_oldest_s {
                Some(age) => format!(
                    "{} pending (oldest {}s), {} failed",
                    s.encode_pending, age, s.encode_failed
                ),
                None => format!("{} pending, {} failed", s.encode_pending, s.encode_failed),
            },
        ),
        (
            "short-term".to_string(),
            match s.short_term_oldest_unencoded_age_s {
                Some(age) => format!("{} pending (oldest {}s)", s.short_term_pending, age),
                None => format!("{} pending", s.short_term_pending),
            },
        ),
    ];
    for (label, value) in rows {
        out.push_str(&format!("  {label:<14}{value}\n"));
    }
    for ((tag, _), display) in s.top_tags.iter().zip(top_tags) {
        out.push_str(&format!("  top tag       {tag} ({display})\n"));
    }
    for (key, count) in &s.top_useful {
        out.push_str(&format!("  useful        {key} ({count})\n"));
    }
    for (key, count) in &s.top_cited {
        out.push_str(&format!("  cited         {key} ({count})\n"));
    }
    out
}
pub(super) fn health_text(h: &store::health::Health) -> String {
    let pct = |v: Option<f64>| match v {
        Some(n) => format!("{n:.2}%"),
        None => "null".to_string(),
    };
    let mut out = format!(
        "ellmephant memory health — scope: {}, {}\n",
        h.scope, h.scope_info.statement
    );
    for (label, value) in [
        ("rows", h.rows.to_string()),
        ("body_chars", h.body_chars.to_string()),
        ("log_chars", h.log_chars.to_string()),
        ("log_share", pct(h.log_share)),
        (
            "dup_pairs",
            match h.dup_pairs {
                Some(n) => n.to_string(),
                None => "null".to_string(),
            },
        ),
        (
            "dup_min_distance",
            match h.dup_pairs_min_distance {
                Some(d) => format!("{d:.4}"),
                None => "null".to_string(),
            },
        ),
        ("woven", pct(h.woven)),
        ("woven_inbound", pct(h.woven_inbound)),
        ("woven_outbound", pct(h.woven_outbound)),
        ("cold30", pct(h.cold30)),
        ("cold30_population", h.cold30_population.to_string()),
        ("tag_distinct", h.tag_distinct.to_string()),
        ("tag_singletons", h.tag_singletons.to_string()),
        ("rows_untagged", h.rows_untagged.to_string()),
        ("edges", h.edges.to_string()),
        (
            "edges_per_row",
            match h.edges_per_row {
                Some(v) => format!("{v:.4}"),
                None => "null".to_string(),
            },
        ),
        ("dangling", h.dangling.to_string()),
        ("expired_unswept", h.expired_unswept.to_string()),
        ("versions", h.versions.to_string()),
        ("version_bytes", h.version_bytes.to_string()),
    ] {
        out.push_str(&format!("  {label:<18}{value}\n"));
    }
    for reason in &h.suppressed {
        out.push_str(&format!("  suppressed        {reason}\n"));
    }
    out.push('\n');
    out.push_str(h.scope_note);
    out.push('\n');
    out
}

pub(super) fn memory_text(mem: &store::Memory, relation: Option<&str>) -> String {
    let mut out = format!("{}\n", mem.key);
    out.push_str(&format!("  {:<8}{}\n", "title", mem.title));
    if let Some(owner) = &mem.owner {
        match relation {
            Some(walk) => out.push_str(&format!("  {:<8}{owner}  {walk}\n", "owner")),
            None => out.push_str(&format!("  {:<8}{owner}\n", "owner")),
        }
    }
    out.push_str(&format!("  {:<8}{}\n", "tags", mem.tags.join(", ")));
    if let Some(source) = &mem.source {
        out.push_str(&format!("  {:<8}{source}\n", "source"));
    }
    out.push_str(&format!(
        "  {:<8}{} visits, {} useful\n",
        "usage", mem.visits, mem.times_useful
    ));
    out.push_str("---\n");
    out.push_str(&mem.body);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use crate::store::{Memory, stats};

    fn stats_fixture(private: bool) -> (tempfile::TempDir, rusqlite::Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("open");
        conn.execute(
            "INSERT INTO pen (name, kind, parent_id) VALUES ('stet', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [],
        )
        .expect("pen");
        crate::store::add(
            &conn,
            &Memory {
                key: crate::names::Key::new("public-note").unwrap(),
                title: "public".to_string(),
                body: "public body".to_string(),
                tags: vec!["shared".to_string()],
                ..Default::default()
            },
        )
        .expect("public");
        if private {
            crate::store::add(
                &conn,
                &Memory {
                    key: crate::names::Key::new("stets-private").unwrap(),
                    title: "private".to_string(),
                    body: "private body".to_string(),
                    audience: crate::names::Audience::new("pen:stet").unwrap(),
                    asserted_by: Some(crate::names::Pen::new("stet").unwrap()),
                    owner: Some(crate::names::Pen::new("stet").unwrap()),
                    tags: vec!["shared".to_string(), "secret".to_string()],
                    ..Default::default()
                },
            )
            .expect("private");
        }
        (dir, conn)
    }

    fn counted_view(
        conn: &rusqlite::Connection,
        reader: &crate::store::audience::Reader,
    ) -> (String, serde_json::Value) {
        let stats = stats::compute(conn, reader).expect("stats");
        let text = super::stats_text(&stats);
        let json = serde_json::to_value(&stats).expect("json");
        (text, json)
    }

    #[test]
    fn stats_show_visible_and_total_side_by_side_for_every_reader() {
        let (_dir, conn) = stats_fixture(true);
        let anonymous = crate::store::audience::Reader::anonymous();
        let pen = crate::store::audience::Reader::pen(&crate::names::Pen::new("james").unwrap());
        let estate =
            crate::store::audience::Reader::pen(&crate::names::Pen::new("estate").unwrap())
                .as_root();
        for (reader, name) in [(&anonymous, "anonymous"), (&pen, "james")] {
            let (text, json) = counted_view(&conn, reader);
            assert!(text.contains("1 visible (of 2) memories"), "{text}");
            assert_eq!(json["memories"], 1, "{json}");
            assert_eq!(json["memories_total"], 2, "{json}");
            assert_eq!(json["tagged"], 1, "{json}");
            assert_eq!(json["tagged_total"], 2, "{json}");
            assert_eq!(json["top_tags"], serde_json::json!([["shared", 1]]));
            assert_eq!(
                json["top_tags_total"],
                serde_json::json!([["shared", 2]]),
                "{json}"
            );
            assert_eq!(json["scope"]["reader"], name, "{json}");
            assert_eq!(json["scope"]["sees_all"], false, "{json}");
        }
        let (text, json) = counted_view(&conn, &estate);
        assert!(text.contains("2 memories"), "{text}");
        assert!(!text.contains("visible (of"), "{text}");
        assert_eq!(json["memories"], 2, "{json}");
        assert!(json.get("memories_total").is_none(), "{json}");
        assert!(json.get("tagged_total").is_none(), "{json}");
        assert!(json.get("top_tags_total").is_none(), "{json}");
        assert_eq!(json["scope"]["reader"], "estate", "{json}");
        assert_eq!(json["scope"]["sees_all"], true, "{json}");
    }

    #[test]
    fn stats_without_a_private_row_stay_single_valued_for_every_reader() {
        let (_dir, conn) = stats_fixture(false);
        let anonymous = crate::store::audience::Reader::anonymous();
        let pen = crate::store::audience::Reader::pen(&crate::names::Pen::new("james").unwrap());
        let estate =
            crate::store::audience::Reader::pen(&crate::names::Pen::new("estate").unwrap())
                .as_root();
        for reader in [&anonymous, &pen, &estate] {
            let (text, json) = counted_view(&conn, reader);
            assert!(text.contains("1 memories"), "{text}");
            assert!(!text.contains("visible (of"), "{text}");
            for key in [
                "memories_total",
                "tagged_total",
                "untagged_total",
                "tag_assignments_total",
                "distinct_tags_total",
                "edges_total",
                "linked_total",
                "orphans_total",
                "commons_total",
                "unattributed_total",
                "added_7d_total",
                "added_30d_total",
                "visits_total_total",
                "useful_total_total",
                "versions_total",
                "top_tags_total",
            ] {
                assert!(json.get(key).is_none(), "{key} leaked into {json}");
            }
            assert!(json["scope"]["reader"].is_string(), "{json}");
            assert!(json["scope"]["sees_all"].is_boolean(), "{json}");
        }
    }

    #[test]
    fn stats_text_prints_the_cited_ranking_and_distribution() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("open");
        for (key, body) in [("hub", "target"), ("fan", "see [[hub]]")] {
            crate::store::add(
                &conn,
                &Memory {
                    key: crate::names::Key::new(key).unwrap(),
                    title: key.to_string(),
                    body: body.to_string(),
                    ..Default::default()
                },
            )
            .expect("add");
        }
        let s = stats::compute(&conn, &crate::store::audience::Reader::anonymous()).expect("stats");
        let text = super::stats_text(&s);
        assert!(
            text.contains("cited         hub (1)"),
            "the ranking names the hub: {text}"
        );
        assert!(
            text.contains("cited dist    0:1 1:1 2-5:0 6+:0"),
            "the distribution is printed, not just the head: {text}"
        );
    }
}
