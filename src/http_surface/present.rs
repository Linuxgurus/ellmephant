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
    pub version: Option<i64>,
    pub links: Option<Vec<crate::store::links::Link>>,
}

impl Present for MemoryCard<'_> {
    fn json(&self) -> String {
        let mut value = serde_json::to_value(self.mem).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = value.as_object_mut() {
            if let Some(n) = self.version {
                obj.insert("version".to_string(), serde_json::json!(n));
            }
            if let Some(links) = &self.links {
                obj.insert("links".to_string(), serde_json::json!(links));
            }
            obj.insert("_nudge".to_string(), serde_json::json!(GET_NUDGE));
        }
        value.to_string()
    }

    fn text(&self) -> String {
        memory_text(self.mem)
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
    let mut out = format!(
        "ellmephant store — {} memories, {} bytes on disk\n",
        s.memories, s.db_bytes
    );
    let rows: Vec<(String, String)> = vec![
        ("body chars".to_string(), s.body_chars.to_string()),
        ("distinct tags".to_string(), s.distinct_tags.to_string()),
        (
            "tagged".to_string(),
            format!("{} / {} memories", s.tagged, s.memories),
        ),
        ("untagged".to_string(), s.untagged.to_string()),
        (
            "link edges".to_string(),
            format!(
                "{} ({} judged, {} legacy)",
                s.edges, s.judged_edges, s.legacy_edges
            ),
        ),
        ("linked".to_string(), s.linked.to_string()),
        (
            "connected deg".to_string(),
            format!("{} (+{} tail)", s.connected_total, s.connected_tail),
        ),
        (
            "degree dist".to_string(),
            format!(
                "0:{} 1:{} 2-5:{} 6+:{}",
                s.connected_distribution.zero,
                s.connected_distribution.one,
                s.connected_distribution.two_to_five,
                s.connected_distribution.six_plus
            ),
        ),
        ("orphans".to_string(), s.orphans.to_string()),
        ("visits".to_string(), s.visits_total.to_string()),
        ("useful".to_string(), s.useful_total.to_string()),
        (
            "versions".to_string(),
            format!(
                "{} row(s), {} bytes, {} of a deleted key; word index {} row(s), {} bytes",
                s.versions,
                s.version_bytes,
                s.version_orphans,
                s.version_fts_rows,
                s.version_fts_bytes
            ),
        ),
        ("expiring 7d".to_string(), s.expiring_7d.to_string()),
        ("expired".to_string(), s.expired_unswept.to_string()),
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
    for (tag, count) in &s.top_tags {
        out.push_str(&format!("  top tag       {tag} ({count})\n"));
    }
    for (key, count) in &s.top_useful {
        out.push_str(&format!("  useful        {key} ({count})\n"));
    }
    for (key, count) in &s.top_connected {
        out.push_str(&format!("  connected     {key} ({count})\n"));
    }
    out
}
pub(super) fn health_text(h: &store::health::Health) -> String {
    let pct = |v: Option<f64>| match v {
        Some(n) => format!("{n:.2}%"),
        None => "null".to_string(),
    };
    let mut out = format!("ellmephant memory health — scope: {}\n", h.scope);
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
        ("cold30", pct(h.cold30)),
        ("cold30_population", h.cold30_population.to_string()),
        ("tag_distinct", h.tag_distinct.to_string()),
        ("tag_singletons", h.tag_singletons.to_string()),
        ("rows_untagged", h.rows_untagged.to_string()),
        (
            "edges",
            format!(
                "{} ({} judged, {} legacy)",
                h.edges, h.judged_edges, h.legacy_edges
            ),
        ),
        (
            "edges_per_row",
            match h.edges_per_row {
                Some(v) => format!("{v:.4}"),
                None => "null".to_string(),
            },
        ),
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

pub(super) fn hygiene_text(report: &store::hygiene::Report) -> String {
    let mut out = format!(
        "hygiene registry — {} type(s); {}\n",
        report.rows.len(),
        report.scope_note
    );
    out.push_str(&format!(
        "  {:<18} {:<9} {:<12} {:<12} {:<6} {}\n",
        "type", "cost", "state", "last run", "open", "next action"
    ));
    for row in &report.rows {
        let cost = row.cost.as_deref().unwrap_or("-");
        let last_run = row.last_run.as_deref().unwrap_or("-");
        let state = if row.suspect {
            format!("{} SUSPECT", row.state)
        } else {
            row.state.to_string()
        };
        out.push_str(&format!(
            "  {:<18} {:<9} {:<12} {:<12} {:<6} {}\n",
            row.kind, cost, state, last_run, row.open_triggers, row.next_action
        ));
    }
    out
}

pub(super) fn memory_text(mem: &store::Memory) -> String {
    let mut out = format!("{}\n", mem.key);
    out.push_str(&format!("  {:<8}{}\n", "title", mem.title));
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
