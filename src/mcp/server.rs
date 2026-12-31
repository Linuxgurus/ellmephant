use super::*;

#[derive(Clone)]
pub struct MemoryServer {
    pub(super) session: Arc<Mutex<Session>>,
    pub(super) watch: Arc<crate::http::LockWatch>,
    pub(super) paths: crate::config::Paths,
    pub(super) cfg: crate::config::Config,
    pub(super) encoder: Arc<super::store::session::Encoder>,
    pub(super) declared: Option<String>,
    pub(super) surface: Surface,
}

impl MemoryServer {
    pub fn new(session: Session) -> Self {
        Self::from_shared(Arc::new(Mutex::new(session)))
    }

    pub fn from_shared(session: Arc<Mutex<Session>>) -> Self {
        Self::with_watch(session, Arc::new(crate::http::LockWatch::new()))
    }

    pub fn with_watch(session: Arc<Mutex<Session>>, watch: Arc<crate::http::LockWatch>) -> Self {
        let (paths, cfg, encoder) = {
            let guard = session.lock().unwrap_or_else(|e| e.into_inner());
            (guard.paths().clone(), guard.cfg().clone(), guard.encoder())
        };
        Self {
            session,
            watch,
            paths,
            cfg,
            encoder,
            declared: None,
            surface: Surface::Full,
        }
    }

    pub fn with_surface(mut self, surface: Surface) -> Self {
        self.surface = surface;
        self
    }

    pub fn with_identity(mut self, name: impl Into<String>) -> Self {
        self.declared = Some(name.into());
        self
    }

    pub fn watch(&self) -> Arc<crate::http::LockWatch> {
        Arc::clone(&self.watch)
    }

    pub(crate) async fn with_store<T, F>(&self, tool: &'static str, f: F) -> crate::error::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Session) -> crate::error::Result<T> + Send + 'static,
    {
        let session = Arc::clone(&self.session);
        let watch = Arc::clone(&self.watch);
        let started = std::time::Instant::now();
        let outcome = tokio::task::spawn_blocking(move || {
            let wait = std::time::Instant::now();
            let mut guard = session
                .lock()
                .map_err(|_| crate::error::Error::Internal("memory store lock poisoned".into()))?;
            tracing::debug!(
                tool,
                wait_ms = wait.elapsed().as_millis() as u64,
                "store lock acquired"
            );
            let _held = watch.held(tool);
            f(&mut guard)
        })
        .await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(Ok(value)) => {
                tracing::debug!(tool, elapsed_ms, "tool ok");
                Ok(value)
            }
            Ok(Err(err)) => {
                tracing::warn!(tool, elapsed_ms, error = %err, "tool error");
                Err(err)
            }
            Err(join) => {
                let err =
                    crate::error::Error::Internal(format!("memory store task failed: {join}"));
                tracing::error!(tool, elapsed_ms, error = %err, "tool task failed");
                Err(err)
            }
        }
    }

    pub(crate) async fn with_read<T, F>(&self, tool: &'static str, f: F) -> crate::error::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Session) -> crate::error::Result<T> + Send + 'static,
    {
        let paths = self.paths.clone();
        let cfg = self.cfg.clone();
        let encoder = Arc::clone(&self.encoder);
        let started = std::time::Instant::now();
        let outcome = tokio::task::spawn_blocking(move || {
            let session = Session::read_only(&paths, cfg, encoder)?;
            f(&session)
        })
        .await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(Ok(value)) => {
                tracing::debug!(tool, elapsed_ms, "read ok");
                Ok(value)
            }
            Ok(Err(err)) => {
                tracing::warn!(tool, elapsed_ms, error = %err, "read error");
                Err(err)
            }
            Err(join) => {
                let err = crate::error::Error::Internal(format!("memory read task failed: {join}"));
                tracing::error!(tool, elapsed_ms, error = %err, "read task failed");
                Err(err)
            }
        }
    }

    pub(crate) fn bump_visit(&self, key: &str) -> Option<i64> {
        let session = self.session.try_lock().ok()?;
        let key = crate::names::Key::new(key).ok()?;
        session.record_visit(&key).ok()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn log_search(
    query: Option<&str>,
    expand: u8,
    bundle: &Bundle,
    short_term: Option<&crate::store::reminisce::ShortTermLeg>,
    response_bytes: usize,
    elapsed_ms: u64,
) {
    let semantic_candidates = bundle.search.as_ref().map(|m| m.semantic_candidates);
    let lexical_candidates = bundle.search.as_ref().map(|m| m.lexical_candidates);
    let short_term_hits = short_term.map_or(0, |leg| leg.items.len());
    let short_term_error = short_term.and_then(|leg| leg.error.as_deref());
    tracing::info!(
        query = query.unwrap_or("-"),
        expand,
        hits = bundle.hits.len(),
        short_term_hits,
        ?short_term_error,
        neighbors = bundle.neighbors.len(),
        ?semantic_candidates,
        ?lexical_candidates,
        response_bytes,
        elapsed_ms,
        "memory_search"
    );
    for hit in &bundle.hits {
        tracing::info!(
            key = %hit.key,
            tags = ?hit.tags,
            via = hit.via.name(),
            distance = ?hit.distance,
            "  hit"
        );
    }
    for item in short_term
        .map(|leg| leg.items.as_slice())
        .unwrap_or_default()
    {
        tracing::info!(
            short_term_id = item.id,
            pen = %item.pen,
            about = %item.about,
            "  provisional"
        );
    }
}

#[cfg(feature = "encoder")]
fn lock(session: &Arc<Mutex<Session>>) -> crate::error::Result<std::sync::MutexGuard<'_, Session>> {
    session
        .lock()
        .map_err(|_| Error::Config("memory store lock poisoned".into()))
}

#[cfg(feature = "encoder")]
const ENCODE_BATCH: usize = 8;

#[cfg(feature = "encoder")]
fn pass(
    session: &Arc<Mutex<Session>>,
    watch: &crate::http::LockWatch,
    encoder: &super::store::session::Encoder,
    idle: &rusqlite::Connection,
    skipped: &mut std::collections::HashMap<String, std::time::Instant>,
    skipped_short: &mut std::collections::HashMap<i64, std::time::Instant>,
) -> crate::error::Result<bool> {
    skipped.retain(|_, at| at.elapsed().as_secs() < SKIP_SECS);
    skipped_short.retain(|_, at| at.elapsed().as_secs() < SKIP_SECS);
    let skip_now: std::collections::HashSet<String> = skipped.keys().cloned().collect();
    if crate::store::encode::next(idle, &skip_now)?.is_none() {
        let skip: std::collections::HashSet<String> = skipped.keys().cloned().collect();
        let queued = {
            let _held = watch.held("memory_encode_refill");
            let session = lock(session)?;
            session.refill(&skip)?
        };
        if queued > 0 {
            tracing::info!(
                queued,
                "encode worker: refilled the queue from what has no vector"
            );
        }
    }
    let claims = {
        let _held = watch.held("memory_encode");
        let session = lock(session)?;
        session.claim_encode_batch(&skip_now, ENCODE_BATCH)?
    };
    if !claims.is_empty() {
        let started = std::time::Instant::now();
        let mut chunks_per_claim: Vec<Option<Vec<String>>> = Vec::with_capacity(claims.len());
        for claim in &claims {
            match encoder.with(|e| e.chunk_document(claim.key(), claim.title(), claim.body())) {
                Ok(chunks) => chunks_per_claim.push(Some(chunks)),
                Err(err) => {
                    skipped.insert(claim.keyslug().to_string(), std::time::Instant::now());
                    tracing::warn!(
                        keyslug = %claim.keyslug(),
                        error = %err,
                        skip_secs = SKIP_SECS,
                        "encode worker: chunk failed — entry dropped, retried after the skip window"
                    );
                    chunks_per_claim.push(None);
                }
            }
        }
        let mut ranges: Vec<Option<(usize, usize)>> = Vec::with_capacity(claims.len());
        let mut docs: Vec<String> = Vec::new();
        for chunk_set in &chunks_per_claim {
            match chunk_set {
                Some(chunks) => {
                    let start = docs.len();
                    docs.extend(chunks.iter().cloned());
                    ranges.push(Some((start, docs.len())));
                }
                None => ranges.push(None),
            }
        }
        let mut embedded: Vec<Option<Vec<Vec<f32>>>> = Vec::with_capacity(claims.len());
        let all_ok = ranges
            .iter()
            .zip(&chunks_per_claim)
            .all(|(r, c)| r.is_some() && c.is_some());
        if all_ok {
            match encoder.with(|e| e.embed(&docs)) {
                Ok(vectors) if vectors.len() == docs.len() => {
                    for (start, end) in ranges.iter().flatten() {
                        embedded.push(Some(vectors[*start..*end].to_vec()));
                    }
                }
                _ => {
                    for (claim, chunks) in claims.iter().zip(&chunks_per_claim) {
                        let Some(chunks) = chunks else {
                            embedded.push(None);
                            continue;
                        };
                        match encoder.with(|e| e.embed(chunks)) {
                            Ok(vectors) => embedded.push(Some(vectors)),
                            Err(err) => {
                                skipped
                                    .insert(claim.keyslug().to_string(), std::time::Instant::now());
                                tracing::warn!(
                                    keyslug = %claim.keyslug(),
                                    error = %err,
                                    skip_secs = SKIP_SECS,
                                    "encode worker: embed failed — entry dropped, retried after the skip window"
                                );
                                embedded.push(None);
                            }
                        }
                    }
                }
            }
        } else {
            for (claim, chunks) in claims.iter().zip(&chunks_per_claim) {
                let Some(chunks) = chunks else {
                    embedded.push(None);
                    continue;
                };
                match encoder.with(|e| e.embed(chunks)) {
                    Ok(vectors) => embedded.push(Some(vectors)),
                    Err(err) => {
                        skipped.insert(claim.keyslug().to_string(), std::time::Instant::now());
                        tracing::warn!(
                            keyslug = %claim.keyslug(),
                            error = %err,
                            skip_secs = SKIP_SECS,
                            "encode worker: embed failed — entry dropped, retried after the skip window"
                        );
                        embedded.push(None);
                    }
                }
            }
        }
        type ReadyClaim<'a> = (&'a crate::store::encode::Claim, Vec<String>, Vec<Vec<f32>>);
        let ready: Vec<ReadyClaim<'_>> = claims
            .iter()
            .zip(chunks_per_claim)
            .zip(embedded)
            .filter_map(|((claim, chunks), vectors)| match (chunks, vectors) {
                (Some(chunks), Some(vectors)) => Some((claim, chunks, vectors)),
                _ => None,
            })
            .collect();
        if !ready.is_empty() {
            let counts = {
                let _held = watch.held("memory_encode_write");
                let session = lock(session)?;
                for (claim, chunks, vectors) in &ready {
                    session.settle_encode_chunks(claim, chunks, vectors)?;
                }
                session.encode_counts()?
            };
            for (claim, _, _) in &ready {
                skipped.remove(claim.keyslug());
                tracing::info!(
                    keyslug = %claim.keyslug(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    batch = ready.len(),
                    pending = counts.pending,
                    "encode worker: encoded"
                );
            }
        }
        return Ok(true);
    }

    let skip_short: std::collections::HashSet<i64> = skipped_short.keys().copied().collect();
    let mut seen_short = skip_short;
    let mut short_ids = Vec::with_capacity(ENCODE_BATCH);
    while short_ids.len() < ENCODE_BATCH {
        let Some(candidate) = crate::store::short_term_vec::next_pending(idle, &seen_short)? else {
            break;
        };
        seen_short.insert(candidate.id);
        short_ids.push(candidate.id);
    }
    if short_ids.is_empty() {
        return Ok(false);
    }
    let pending = {
        let _held = watch.held("short_term_encode");
        let session = lock(session)?;
        let mut pending = Vec::new();
        for id in short_ids {
            if let Some(item) = session.claim_short_term(id)? {
                pending.push(item);
            }
        }
        pending
    };
    if pending.is_empty() {
        return Ok(false);
    }
    let started = std::time::Instant::now();
    let information: Vec<String> = pending.iter().map(|p| p.information.clone()).collect();
    let mut embedded: Vec<Option<Vec<f32>>> = Vec::with_capacity(pending.len());
    match encoder.with(|e| e.embed(&information)) {
        Ok(vectors) if vectors.len() == information.len() => {
            embedded.extend(vectors.into_iter().map(Some));
        }
        _ => {
            for (item, info) in pending.iter().zip(&information) {
                match encoder.with(|e| e.embed_one(info)) {
                    Ok(vector) => embedded.push(Some(vector)),
                    Err(err) => {
                        skipped_short.insert(item.id, std::time::Instant::now());
                        tracing::warn!(
                            short_term_id = item.id,
                            error = %err,
                            skip_secs = SKIP_SECS,
                            "encode worker: short-term embed failed — row left unencoded, retried after the skip window"
                        );
                        embedded.push(None);
                    }
                }
            }
        }
    }
    let ready: Vec<(&crate::store::short_term_vec::Pending, Vec<f32>)> = pending
        .iter()
        .zip(embedded)
        .filter_map(|(item, vector)| vector.map(|vector| (item, vector)))
        .collect();
    if !ready.is_empty() {
        let settled = {
            let _held = watch.held("short_term_encode_write");
            let session = lock(session)?;
            let mut settled = Vec::new();
            for (item, vector) in &ready {
                if session.settle_short_term(item, vector)? {
                    settled.push(item.id);
                }
            }
            settled
        };
        for id in settled {
            skipped_short.remove(&id);
            tracing::info!(
                short_term_id = id,
                elapsed_ms = started.elapsed().as_millis() as u64,
                batch = ready.len(),
                "encode worker: encoded short-term"
            );
        }
    }
    Ok(true)
}

#[cfg(feature = "encoder")]
const SKIP_SECS: u64 = 600;

#[cfg(feature = "encoder")]
pub struct EncodeWorker {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "encoder")]
impl EncodeWorker {
    pub fn stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(feature = "encoder")]
impl Drop for EncodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(feature = "encoder")]
impl MemoryServer {
    pub fn spawn_encode_worker(&self, interval: std::time::Duration) -> EncodeWorker {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let session = Arc::clone(&self.session);
        let watch = Arc::clone(&self.watch);
        let encoder = Arc::clone(&self.encoder);
        let paths = self.paths.clone();
        let thread = std::thread::Builder::new()
            .name("encode-worker".into())
            .spawn(move || {
                let idle = match crate::db::open_read_only(&paths) {
                    Ok(conn) => conn,
                    Err(err) => {
                        tracing::error!(error = %err, "encode worker: cannot read the store");
                        return;
                    }
                };
                tracing::info!(
                    interval_ms = interval.as_millis() as u64,
                    "encode worker up"
                );
                let mut skipped: std::collections::HashMap<String, std::time::Instant> =
                    std::collections::HashMap::new();
                let mut skipped_short: std::collections::HashMap<i64, std::time::Instant> =
                    std::collections::HashMap::new();
                let mut held_stale = false;
                while !flag.load(Ordering::SeqCst) {
                    let stale = crate::index::vec::projection_stale(&idle).unwrap_or(false);
                    if stale {
                        if !held_stale {
                            tracing::warn!(
                                "encode worker: index STALE — holding every job; a rebuild was \
                                 refused or not run (see `rebuild_max_documents`)"
                            );
                            held_stale = true;
                        }
                        std::thread::sleep(interval);
                        continue;
                    }
                    held_stale = false;
                    match pass(
                        &session,
                        &watch,
                        &encoder,
                        &idle,
                        &mut skipped,
                        &mut skipped_short,
                    ) {
                        Ok(true) => {
                            if crate::store::encode::pending(&idle).unwrap_or(0) == 0 {
                                let outcome = {
                                    let _held = watch.held("memory_encode_write");
                                    match lock(&session) {
                                        Ok(s) => s.note_rebuild_finished(),
                                        Err(err) => Err(err),
                                    }
                                };
                                if let Err(err) = outcome {
                                    tracing::warn!(error = %err, "encode worker: cannot close the rebuild's books");
                                }
                            }
                            continue;
                        }
                        Ok(false) => {}
                        Err(err) => tracing::warn!(error = %err, "encode worker: pass failed"),
                    }
                    std::thread::sleep(interval);
                }
            })
            .map_err(|err| tracing::error!(error = %err, "encode worker: cannot spawn"))
            .ok();
        EncodeWorker { stop, thread }
    }
}

impl MemoryServer {
    pub async fn encode_now(&self, key: &str) -> crate::error::Result<bool> {
        let key = crate::names::Key::new(key)?;
        self.with_store("memory_encode_now", move |s| s.encode_document(&key))
            .await
    }
}
