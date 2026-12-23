use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::audience::Reader;
use crate::store::clock;

pub const DEFAULT_REPORT_DAYS: i64 = 7;
pub const MAX_REPORT_DAYS: i64 = 365;
pub const DEFAULT_SAMPLE_LIMIT: usize = 10;
pub const MAX_SAMPLE_LIMIT: usize = 100;

const SIZE_BUCKETS: &[&str] = &[
    "0", "1-50", "51-100", "101-150", "151-200", "201-250", "251+",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub window: ReportWindow,
    pub discard: ReportDiscard,
    pub refusals: ReportRefusals,
    pub latency: ReportLatency,
    pub queue: ReportQueue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportWindow {
    pub days: i64,
    pub since: String,
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscardSample {
    pub id: i64,
    pub information: String,
    pub about: String,
    pub facts: Vec<String>,
    pub tags: Vec<String>,
    pub pen: String,
    pub kind: String,
    pub reason: String,
    pub discarded_at: String,
    pub relearn_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_relearned_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportDiscard {
    pub count: i64,
    pub by_reason: BTreeMap<String, i64>,
    pub sample: Vec<DiscardSample>,
    pub total_relearned: i64,
    pub relearned_rows: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportRefusals {
    pub count: i64,
    pub over_cap_count: i64,
    pub accepted_count: i64,
    pub rate: Option<f64>,
    pub over_cap_rate: Option<f64>,
    pub by_size_bucket: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportLatency {
    pub filed_count: i64,
    pub p50_seconds: Option<i64>,
    pub p90_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportQueue {
    pub pending: i64,
    pub oldest_pending_age_s: Option<i64>,
    pub grouped: i64,
    pub discarded: i64,
    pub groups_of_one: i64,
}

pub fn report(
    conn: &Connection,
    _reader: &Reader,
    days: i64,
    _sample_limit: usize,
) -> Result<Report> {
    let days = days.clamp(1, MAX_REPORT_DAYS);
    let until = clock::now(conn)?;
    let since: String = conn.query_row(
        "SELECT datetime(?1, ?2)",
        params![until, format!("-{days} days")],
        |r| r.get(0),
    )?;
    Ok(Report {
        window: ReportWindow { days, since, until },
        discard: ReportDiscard {
            count: 0,
            by_reason: BTreeMap::new(),
            sample: Vec::new(),
            total_relearned: 0,
            relearned_rows: 0,
        },
        refusals: ReportRefusals {
            count: 0,
            over_cap_count: 0,
            accepted_count: 0,
            rate: None,
            over_cap_rate: None,
            by_size_bucket: SIZE_BUCKETS.iter().map(|b| ((*b).to_string(), 0)).collect(),
        },
        latency: ReportLatency {
            filed_count: 0,
            p50_seconds: None,
            p90_seconds: None,
        },
        queue: ReportQueue {
            pending: 0,
            oldest_pending_age_s: None,
            grouped: 0,
            discarded: 0,
            groups_of_one: 0,
        },
    })
}
