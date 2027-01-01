use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use rusqlite::{Connection, OpenFlags};

use crate::config::{Config, Paths};
use crate::store::{encode, tags};
use crate::{db, index};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Default)]
pub struct LockWatch {
    held_since_ms: Arc<AtomicU64>,
    tool: Arc<Mutex<Option<&'static str>>>,
}

impl LockWatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn held(&self, tool: &'static str) -> LockGuard {
        *self.lock_tool() = Some(tool);
        self.held_since_ms.store(now_ms(), Ordering::SeqCst);
        LockGuard {
            held_since_ms: Arc::clone(&self.held_since_ms),
            tool: Arc::clone(&self.tool),
        }
    }

    pub fn busy_ms(&self) -> Option<u64> {
        let since = self.held_since_ms.load(Ordering::SeqCst);
        (since != 0).then(|| now_ms().saturating_sub(since))
    }

    pub fn holder(&self) -> Option<&'static str> {
        *self.lock_tool()
    }

    pub(crate) fn witness(&self) -> String {
        match self.busy_ms() {
            Some(ms) => match self.holder() {
                Some(tool) => format!("busy {:.1}s ({tool})", ms as f64 / 1000.0),
                None => format!("busy {:.1}s", ms as f64 / 1000.0),
            },
            None => "free".to_string(),
        }
    }

    fn lock_tool(&self) -> std::sync::MutexGuard<'_, Option<&'static str>> {
        self.tool.lock().unwrap_or_else(|e| e.into_inner())
    }
}
pub struct LockGuard {
    held_since_ms: Arc<AtomicU64>,
    tool: Arc<Mutex<Option<&'static str>>>,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        *self.tool.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.held_since_ms.store(0, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct HttpState {
    pub paths: Paths,
    pub cfg: Config,
    pub watch: Arc<LockWatch>,
    pub started: Instant,
    write_token: Option<String>,
    server: Option<crate::mcp::MemoryServer>,
}

impl HttpState {
    pub fn new(paths: Paths, cfg: Config, watch: Arc<LockWatch>, started: Instant) -> Self {
        Self {
            paths,
            cfg,
            watch,
            started,
            write_token: std::env::var("ELLMEPHANT_WRITE_TOKEN")
                .ok()
                .filter(|t| !t.is_empty()),
            server: None,
        }
    }

    pub fn with_write_token(mut self, token: Option<String>) -> Self {
        self.write_token = token;
        self
    }

    pub fn with_server(mut self, server: crate::mcp::MemoryServer) -> Self {
        self.server = Some(server);
        self
    }

    pub fn write_token(&self) -> Option<&str> {
        self.write_token.as_deref()
    }

    pub(crate) fn server(&self) -> Option<&crate::mcp::MemoryServer> {
        self.server.as_ref()
    }
}

pub(crate) struct HealthReport {
    pub(crate) version: &'static str,
    pub(crate) uptime_s: u64,
    pub(crate) schema: i32,
    pub(crate) latest: i32,
    pub(crate) memories: i64,
    pub(crate) vectors: i64,
    pub(crate) chunk_vectors: i64,
    pub(crate) projection: String,
    pub(crate) links: i64,
    pub(crate) tags: usize,
    pub(crate) versions: i64,
    pub(crate) version_bytes: i64,
    pub(crate) writer: String,
    pub(crate) encode_pending: i64,
    pub(crate) encode_failed: i64,
    pub(crate) encode_oldest_s: Option<i64>,
    pub(crate) short_term_pending: i64,
    pub(crate) short_term_oldest_unencoded_age_s: Option<i64>,
    pub(crate) snapshot_age_s: Option<i64>,
    pub(crate) ready: bool,
    pub(crate) reason: Option<String>,
}

const WRITER_GRACE_MS: u64 = 2_000;

impl HealthReport {
    fn failed(reason: &str) -> Self {
        Self {
            version: crate::VERSION,
            uptime_s: 0,
            schema: 0,
            latest: db::migrate::latest(),
            memories: 0,
            vectors: 0,
            chunk_vectors: 0,
            projection: "unknown".to_string(),
            links: 0,
            tags: 0,
            versions: 0,
            version_bytes: 0,
            writer: "free".to_string(),
            encode_pending: 0,
            encode_failed: 0,
            encode_oldest_s: None,
            short_term_pending: 0,
            short_term_oldest_unencoded_age_s: None,
            snapshot_age_s: None,
            ready: false,
            reason: Some(reason.to_string()),
        }
    }

    fn to_text(&self) -> String {
        let status = if self.ready { "ready" } else { "NOT READY" };
        let mut out = format!("ellmephant {} {status}\n", self.version);
        out.push_str(&format!("  {:<12}{}s\n", "uptime", self.uptime_s));
        out.push_str(&format!(
            "  {:<12}v{} (binary v{})\n",
            "schema", self.schema, self.latest
        ));
        out.push_str(&format!("  {:<12}{}\n", "memories", self.memories));
        out.push_str(&format!(
            "  {:<12}{}/{}\n",
            "vectors", self.vectors, self.memories
        ));
        out.push_str(&format!(
            "  {:<12}{}\n",
            "chunk-vectors", self.chunk_vectors
        ));
        out.push_str(&format!("  {:<12}{}\n", "projection", self.projection));
        out.push_str(&format!("  {:<12}{} edge(s)\n", "links", self.links));
        out.push_str(&format!("  {:<12}{} tag(s)\n", "tags", self.tags));
        out.push_str(&format!(
            "  {:<12}{} row(s), {} bytes\n",
            "versions", self.versions, self.version_bytes
        ));
        out.push_str(&format!("  {:<12}{}\n", "writer", self.writer));
        let queue = if self.schema < encode::SCHEMA {
            format!(
                "not in schema v{} — the store is behind this binary",
                encode::SCHEMA
            )
        } else if let Some(age) = self.encode_oldest_s {
            format!("{} pending (oldest {}s)", self.encode_pending, age)
        } else {
            format!("{} pending", self.encode_pending)
        };
        out.push_str(&format!("  {:<12}{queue}\n", "encode"));
        let short_queue = if self.schema < crate::store::short_term_vec::SCHEMA {
            format!(
                "not in schema v{} — the store is behind this binary",
                crate::store::short_term_vec::SCHEMA
            )
        } else if let Some(age) = self.short_term_oldest_unencoded_age_s {
            format!("{} pending (oldest {}s)", self.short_term_pending, age)
        } else {
            format!("{} pending", self.short_term_pending)
        };
        out.push_str(&format!("  {:<12}{short_queue}\n", "short-term"));
        let snap = match self.snapshot_age_s {
            Some(age) => format!("{age}s ago"),
            None => "none yet — the backup is copying a LIVE database".to_string(),
        };
        out.push_str(&format!("  {:<12}{snap}\n", "snapshot"));
        if let Some(reason) = &self.reason {
            out.push_str(&format!("  {:<12}false: {reason}\n", "ready"));
        }
        out
    }

    fn to_prometheus(&self) -> String {
        let mut out = String::new();
        out.push_str(
            "# HELP ellmephant_build_info Build information.\n# TYPE ellmephant_build_info gauge\n",
        );
        out.push_str(&format!(
            "ellmephant_build_info{{version=\"{}\"}} 1\n",
            prom_escape(self.version)
        ));
        push_gauge(
            &mut out,
            "ellmephant_ready",
            "1 when the store is ready to serve, else 0.",
            if self.ready { 1 } else { 0 },
        );
        push_gauge(
            &mut out,
            "ellmephant_uptime_seconds",
            "Process uptime in seconds.",
            self.uptime_s,
        );
        push_gauge(
            &mut out,
            "ellmephant_schema_version",
            "Store schema version.",
            self.schema,
        );
        push_gauge(
            &mut out,
            "ellmephant_schema_latest",
            "Latest schema version this binary knows.",
            self.latest,
        );
        push_gauge(
            &mut out,
            "ellmephant_memories",
            "Number of stored memories.",
            self.memories,
        );
        push_gauge(
            &mut out,
            "ellmephant_vectors",
            "Number of stored document-level (averaged) embedding vectors.",
            self.vectors,
        );
        push_gauge(
            &mut out,
            "ellmephant_chunk_vectors",
            "Number of stored per-chunk embedding vectors.",
            self.chunk_vectors,
        );
        out.push_str("# HELP ellmephant_projection_info Projection verdict (one series is 1).\n# TYPE ellmephant_projection_info gauge\n");
        out.push_str(&format!(
            "ellmephant_projection_info{{verdict=\"{}\"}} 1\n",
            prom_escape(&self.projection)
        ));
        push_gauge(
            &mut out,
            "ellmephant_links",
            "Number of memory links.",
            self.links,
        );
        push_gauge(
            &mut out,
            "ellmephant_tags",
            "Number of distinct tags.",
            self.tags,
        );
        push_gauge(
            &mut out,
            "ellmephant_versions",
            "Number of retained memory versions.",
            self.versions,
        );
        push_gauge(
            &mut out,
            "ellmephant_version_bytes",
            "Bytes used by retained memory versions.",
            self.version_bytes,
        );
        push_gauge(
            &mut out,
            "ellmephant_writer_busy",
            "1 when the writer lock is held, else 0.",
            if self.writer == "free" { 0 } else { 1 },
        );
        push_gauge(
            &mut out,
            "ellmephant_encode_pending",
            "Documents waiting for a vector.",
            self.encode_pending,
        );
        push_gauge(
            &mut out,
            "ellmephant_encode_failed",
            "Documents the encoder gave up on.",
            self.encode_failed,
        );
        if let Some(age) = self.encode_oldest_s {
            push_gauge(
                &mut out,
                "ellmephant_encode_oldest_seconds",
                "Age of the oldest pending encode in seconds.",
                age.max(0),
            );
        }
        push_gauge(
            &mut out,
            "ellmephant_short_term_pending",
            "Short-term rows waiting for a vector.",
            self.short_term_pending,
        );
        if let Some(age) = self.short_term_oldest_unencoded_age_s {
            push_gauge(
                &mut out,
                "ellmephant_short_term_oldest_unencoded_seconds",
                "Age of the oldest unencoded short-term row in seconds.",
                age.max(0),
            );
        }
        if let Some(age) = self.snapshot_age_s {
            push_gauge(
                &mut out,
                "ellmephant_snapshot_age_seconds",
                "Age of the consistent snapshot in seconds.",
                age.max(0),
            );
        }
        out
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "version": self.version,
            "ready": self.ready,
            "reason": self.reason,
            "uptime_s": self.uptime_s,
            "schema": self.schema,
            "latest": self.latest,
            "memories": self.memories,
            "vectors": self.vectors,
            "chunk_vectors": self.chunk_vectors,
            "projection": self.projection,
            "links": self.links,
            "tags": self.tags,
            "versions": self.versions,
            "version_bytes": self.version_bytes,
            "writer": self.writer,
            "encode_pending": self.encode_pending,
            "encode_failed": self.encode_failed,
            "encode_oldest_s": self.encode_oldest_s,
            "short_term_pending": self.short_term_pending,
            "short_term_oldest_unencoded_age_s": self.short_term_oldest_unencoded_age_s,
            "snapshot_age_s": self.snapshot_age_s,
        })
    }
}

pub(crate) fn probe(paths: &Paths, watch: &LockWatch, started: Instant) -> HealthReport {
    let latest = db::migrate::latest();
    let mut report = HealthReport {
        version: crate::VERSION,
        uptime_s: started.elapsed().as_secs(),
        schema: 0,
        latest,
        memories: 0,
        vectors: 0,
        chunk_vectors: 0,
        projection: "unrecorded".to_string(),
        links: 0,
        tags: 0,
        versions: 0,
        version_bytes: 0,
        writer: watch.witness(),
        encode_pending: 0,
        encode_failed: 0,
        encode_oldest_s: None,
        short_term_pending: 0,
        short_term_oldest_unencoded_age_s: None,
        snapshot_age_s: None,
        ready: false,
        reason: None,
    };
    report.snapshot_age_s = crate::store::snapshot::age_seconds(paths.root());
    if !paths.db().exists() {
        report.reason = Some("store missing".to_string());
        return report;
    }
    let stale = match read_store(paths, &mut report) {
        Ok(stale) => stale,
        Err(err) => {
            report.reason = Some(err.to_string());
            return report;
        }
    };
    let wedged = watch.busy_ms().is_some_and(|ms| ms > WRITER_GRACE_MS);
    report.ready = report.schema == latest && !stale && !wedged;
    if !report.ready {
        report.reason = Some(if report.schema != latest {
            format!("schema v{} behind binary v{latest}", report.schema)
        } else if stale {
            "projection STALE — run `reembed`".to_string()
        } else {
            format!(
                "writer held too long (`{}`) — a write would queue behind it",
                report.writer
            )
        });
    }
    report
}

fn read_store(paths: &Paths, report: &mut HealthReport) -> crate::error::Result<bool> {
    index::vec::register_extension();
    let conn = Connection::open_with_flags(paths.db(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    report.schema = db::migrate::version(&conn)?;
    report.memories = conn.query_row("SELECT count(*) FROM memory", [], |r| r.get(0))?;
    report.vectors = match index::vec::stored_dim(&conn)? {
        Some(_) => index::vec::count(&conn)?,
        None => 0,
    };
    report.chunk_vectors = index::vec::chunk_count(&conn)?;
    let stale = index::vec::projection_stale(&conn)?;
    report.links = conn.query_row("SELECT count(*) FROM memory_link", [], |r| r.get(0))?;
    report.tags = tags::list(&conn)?.len();
    let (versions, version_bytes) = crate::store::version::count(&conn)?;
    report.versions = versions;
    report.version_bytes = version_bytes;
    if report.schema >= encode::SCHEMA {
        let queue = encode::counts(&conn)?;
        report.encode_pending = queue.pending;
        report.encode_oldest_s = queue.oldest_s;
    }
    if report.schema >= crate::store::short_term_vec::SCHEMA {
        let queue = crate::store::short_term_vec::counts(&conn)?;
        report.short_term_pending = queue.pending;
        report.short_term_oldest_unencoded_age_s = queue.oldest_s;
    }
    let verdict = encode::projection(&conn)?;
    report.projection = verdict.verdict(report.vectors, report.memories);
    Ok(stale)
}

/// Escape a Prometheus label value: backslash, quote and newline are the only characters that need it.
fn prom_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn push_gauge(out: &mut String, name: &str, help: &str, value: impl std::fmt::Display) {
    out.push_str(&format!(
        "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
    ));
}

pub async fn health(
    State(state): State<HttpState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let json = matches!(params.get("format").map(String::as_str), Some("json"));
    let probe_state = state.clone();
    let report = tokio::task::spawn_blocking(move || {
        probe(&probe_state.paths, &probe_state.watch, probe_state.started)
    })
    .await
    .unwrap_or_else(|_| HealthReport::failed("health probe task failed"));
    let status = if report.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let (content_type, body) = if json {
        ("application/json", report.to_json().to_string())
    } else {
        ("text/plain; charset=utf-8", report.to_text())
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .expect("health response")
}

/// Prometheus text exposition of the same read-only probe `/health` uses. Always 200 when the
/// process answers: readiness is a metric (`ellmephant_ready`), not a failed scrape.
pub async fn metrics(State(state): State<HttpState>) -> Response {
    let probe_state = state.clone();
    let report = tokio::task::spawn_blocking(move || {
        probe(&probe_state.paths, &probe_state.watch, probe_state.started)
    })
    .await
    .unwrap_or_else(|_| HealthReport::failed("metrics probe task failed"));
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )
        .body(Body::from(report.to_prometheus()))
        .expect("metrics response")
}
