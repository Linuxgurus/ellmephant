use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension};

use crate::config::{Config, Paths};
use crate::db;
use crate::embed::{Embedder, VecSpec};
use crate::error::{Error, Result};
use crate::model;
use crate::names::{Key, Pen};
use crate::search::{self, Bundle, Query};
use crate::store::{self, Memory, claim, encode, links, maintain};

mod channel;
mod config;
mod consistency;
mod consolidator;
mod encode_batch;
mod history;
mod mail;
mod record;
mod short_term;

pub struct Encoder {
    spec: model::Spec,
    cfg: Config,
    inner: std::sync::OnceLock<Box<dyn Embedder>>,
    loading: std::sync::Mutex<()>,
}

impl Encoder {
    pub fn new(spec: model::Spec, cfg: Config) -> Arc<Self> {
        Arc::new(Self {
            spec,
            cfg,
            inner: std::sync::OnceLock::new(),
            loading: std::sync::Mutex::new(()),
        })
    }

    fn embedder(&self) -> Result<&dyn Embedder> {
        if let Some(embedder) = self.inner.get() {
            return Ok(embedder.as_ref());
        }
        {
            let _loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.get().is_none() {
                tracing::info!(
                    model = %self.cfg.model,
                    device = %self.cfg.device,
                    precision = %self.cfg.precision,
                    dim = self.cfg.dim,
                    "loading encoder"
                );
                let started = std::time::Instant::now();
                let loaded: Box<dyn Embedder> = crate::embed::load_embedder(&self.spec, &self.cfg)?;
                let _ = self.inner.set(loaded);
                tracing::info!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "encoder loaded"
                );
            }
        }
        Ok(self.inner.get().expect("set just above").as_ref())
    }

    pub fn warm(&self) -> Result<()> {
        self.embedder().map(|_| ())
    }

    pub fn with<T>(&self, f: impl FnOnce(&dyn Embedder) -> Result<T>) -> Result<T> {
        f(self.embedder()?)
    }

    pub fn with_optional<T>(
        &self,
        f: impl FnOnce(Option<&dyn Embedder>, Option<String>) -> Result<T>,
    ) -> Result<T> {
        match self.embedder() {
            Ok(embedder) => f(Some(embedder), None),
            Err(err) => f(None, Some(err.to_string())),
        }
    }

    pub fn inject(&self, embedder: Box<dyn Embedder>) {
        let _ = self.inner.set(embedder);
    }
}

pub struct Session {
    paths: Paths,
    cfg: Config,
    conn: Connection,
    encoder: Arc<Encoder>,
}

impl Session {
    pub fn open(paths: Paths, cfg: Config, spec: model::Spec) -> Result<Self> {
        let conn = db::open_with(&paths, &cfg)?;
        let encoder = Encoder::new(spec, cfg.clone());
        let vec_spec = VecSpec::new(cfg.vec_model_id(), cfg.dim);
        if maintain::spec_changed(&conn, &vec_spec, &cfg.instruction)? {
            encoder.warm()?;
        }
        maintain::reembed_on_spec_change(&conn, &cfg)?;
        Ok(Self {
            paths,
            cfg,
            conn,
            encoder,
        })
    }

    pub fn read_only(paths: &Paths, cfg: Config, encoder: Arc<Encoder>) -> Result<Self> {
        let conn = db::open_read_only(paths)?;
        Ok(Self {
            paths: paths.clone(),
            cfg,
            conn,
            encoder,
        })
    }

    pub fn with_embedder(self, embedder: Box<dyn Embedder>) -> Self {
        self.encoder.inject(embedder);
        self
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn encoder(&self) -> Arc<Encoder> {
        Arc::clone(&self.encoder)
    }

    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    pub fn vec_spec(&self) -> VecSpec {
        VecSpec::new(self.cfg.vec_model_id(), self.cfg.dim)
    }

    pub fn default_k(&self) -> usize {
        self.cfg.default_k
    }

    pub fn default_max_distance(&self) -> Option<f32> {
        self.cfg.default_max_distance
    }

    pub fn memory_merge(&self, patch: &store::Patch) -> Result<store::MergeOutcome> {
        store::merge(&self.conn, patch)
    }

    pub(crate) fn show(&self, key: &Key) -> Result<Memory> {
        let Some(mem) = store::get(&self.conn, key)? else {
            return Err(Error::NotFound(key.to_string()));
        };
        let now = store::clock::now(&self.conn)?;
        if !store::clock::live(mem.keep_until.as_deref(), &now) {
            return Err(Error::NotFound(key.to_string()));
        }
        Ok(mem)
    }

    pub fn may_act_as(&self, proven: &Pen, claimed: &Pen) -> Result<()> {
        store::may_act_as(&self.conn, proven, claimed)
    }

    pub fn mint(&self, caller: &Pen, name: &Pen, kind: &str) -> Result<store::Minted> {
        store::mint(&self.conn, caller, name, kind)
    }

    pub fn rotate_credential(&self, caller: &Pen, target: &Pen) -> Result<String> {
        store::credential::rotate(&self.conn, Some(caller), target)
    }

    pub fn confirm_credential(&self, pen: &Pen, proof: &str) -> Result<bool> {
        store::credential::confirm(&self.conn, pen, proof)
    }

    pub fn whois(&self, viewer: &Pen, pen: &Pen) -> Result<store::Whois> {
        store::whois(&self.conn, viewer, pen)
    }

    pub fn freeze(&self, caller: &Pen, target: &Pen) -> Result<store::Frozen> {
        store::freeze(&self.conn, target, caller)
    }

    pub fn unfreeze(&self, caller: &Pen, target: &Pen) -> Result<()> {
        store::unfreeze(&self.conn, target, caller)
    }

    pub fn merge_into(
        &self,
        from: &Key,
        into: &Key,
        acted_by: Option<&Pen>,
    ) -> Result<links::MergeInto> {
        links::merge_into(&self.conn, from, into, acted_by)
    }

    pub fn rename_memory(
        &self,
        caller: &Pen,
        old: &Key,
        new: &Key,
    ) -> Result<links::RenameOutcome> {
        store::rename::rename_by(&self.conn, caller, old, new)
    }

    pub fn append(
        &self,
        key: &Key,
        line: &str,
        acted_by: Option<&Pen>,
        force: bool,
    ) -> Result<store::append::Appended> {
        store::append::append(&self.conn, key, line, acted_by, force)
    }

    pub fn fold_into(
        &self,
        from: &Key,
        into: &Key,
        acted_by: Option<&Pen>,
    ) -> Result<links::FoldOutcome> {
        links::fold_into(&self.conn, from, into, acted_by)
    }

    pub fn fetch(&self, key: &Key) -> Result<Memory> {
        let mut mem = self.show(key)?;
        mem.visits = store::record_visit(&self.conn, key)?;
        Ok(mem)
    }

    pub fn record_visit(&self, key: &Key) -> Result<i64> {
        store::record_visit(&self.conn, key)
    }

    pub fn record_useful_many(&self, keys: &[Key]) -> Result<store::UsefulSweep> {
        store::record_useful_many(&self.conn, keys)
    }

    pub fn dupes(&self, max_distance: f32, limit: usize) -> Result<Vec<store::dupes::DupePair>> {
        store::dupes::find(&self.conn, max_distance, limit)
    }

    pub fn dupes_plan(&self, max_distance: f32, limit: usize) -> Result<store::dupes::MergePlan> {
        store::dupes::plan_for(&self.conn, max_distance, limit)
    }

    pub fn rm(&self, key: &Key, acted_by: Option<&Pen>) -> Result<bool> {
        store::delete(&self.conn, key, acted_by)
    }

    pub fn versions(&self, key: &Key) -> Result<Vec<store::version::Version>> {
        self.version_guard(key)?;
        store::version::history(&self.conn, crate::store::links::Kind::Memory, key)
    }

    fn version_guard(&self, key: &Key) -> Result<()> {
        let now = store::clock::now(&self.conn)?;
        if let Some(mem) = store::get(&self.conn, key)?
            && !store::clock::live(mem.keep_until.as_deref(), &now)
        {
            return Err(Error::NotFound(key.to_string()));
        }
        Ok(())
    }

    pub fn version(&self, key: &Key, n: i64) -> Result<Option<Memory>> {
        self.version_guard(key)?;
        match store::version::read(&self.conn, crate::store::links::Kind::Memory, key, n)? {
            Some(snap) => Ok(Some(serde_json::from_value(snap)?)),
            None => Ok(None),
        }
    }

    pub fn version_index(&self, orphans_only: bool) -> Result<Vec<store::version::HistoryIndex>> {
        let mut rows = store::version::index(&self.conn, crate::store::links::Kind::Memory)?;
        rows.retain(|r| self.version_guard(&r.key).is_ok());
        if orphans_only {
            rows.retain(|r| r.orphan);
        }
        Ok(rows)
    }

    pub fn version_count(&self, key: &Key) -> Result<i64> {
        store::version::count_for(&self.conn, crate::store::links::Kind::Memory, key)
    }

    pub fn exists(&self, key: &Key) -> Result<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM memory WHERE key = ?1",
                rusqlite::params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn miss_facts(&self, key: &Key) -> Result<MissFacts> {
        let memories = store::scope::Scope::all_live().count(&self.conn, "memory", "")?;
        let may_see_history = self.version_guard(key).is_ok();
        let versions = if may_see_history {
            store::version::count_for(&self.conn, crate::store::links::Kind::Memory, key)?
        } else {
            0
        };
        let newest: Option<String> = if may_see_history {
            self.conn.query_row(
                "SELECT MAX(written_at) FROM memory_version WHERE type = 'memory' AND key = ?1",
                rusqlite::params![key],
                |r| r.get(0),
            )?
        } else {
            None
        };
        Ok(MissFacts {
            store: self.paths.db().display().to_string(),
            memories,
            schema: crate::db::migrate::version(&self.conn)?,
            versions,
            newest,
        })
    }

    pub fn vectors_of(&self, kind: &str) -> Result<i64> {
        crate::index::vec::count_of(&self.conn, kind)
    }

    pub fn search_deleted(
        &self,
        text: &str,
        k: usize,
        max_distance: Option<f32>,
    ) -> Result<Vec<crate::index::vec::Tombstone>> {
        self.encoder.with(|e| {
            let vector = e.embed_query(text)?;
            crate::index::vec::knn_deleted(
                &self.conn,
                &vector,
                &crate::index::vec::Knn { k, max_distance },
            )
        })
    }

    pub fn search(&self, q: &Query) -> Result<Bundle> {
        let needs_embedder = q
            .text
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        if needs_embedder {
            self.encoder.with(|e| search::run(&self.conn, Some(e), q))
        } else {
            search::run(&self.conn, None, q)
        }
    }

    pub fn reminisce(
        &self,
        query: &str,
        limit: usize,
        k: Option<usize>,
    ) -> store::reminisce::Reply {
        let short_term = match self.reminisce_short_term(query, limit) {
            Ok(items) => store::reminisce::ShortTermLeg { items, error: None },
            Err(error) => store::reminisce::ShortTermLeg {
                items: Vec::new(),
                error: Some(format!("short-term lookup failed: {error}")),
            },
        };
        let long_term = match self.reminisce_long_term(query, k) {
            Ok(hits) => store::reminisce::LongTermLeg { hits, error: None },
            Err(error) => store::reminisce::LongTermLeg {
                hits: Vec::new(),
                error: Some(format!("long-term lookup failed: {error}")),
            },
        };
        store::reminisce::Reply {
            short_term,
            long_term,
        }
    }

    fn reminisce_long_term(&self, query: &str, k: Option<usize>) -> Result<Vec<search::Hit>> {
        let text = query.trim();
        let q = Query {
            text: (!text.is_empty()).then(|| text.to_string()),
            k: k.unwrap_or_else(|| self.default_k()),
            max_distance: self.default_max_distance(),
            ..Query::default()
        };
        Ok(self.search(&q)?.hits)
    }

    pub fn stats(&self, with_tags: bool) -> Result<store::stats::Stats> {
        store::stats::compute_with(&self.conn, with_tags)
    }

    pub fn health(&self) -> Result<store::health::Health> {
        store::health::compute(&self.conn)
    }

    pub fn garbage(&self, args: &store::garbage::Args) -> Result<store::garbage::Report> {
        store::garbage::find(&self.conn, args)
    }

    pub fn tag_collisions(&self) -> Result<store::tags::Collisions> {
        store::tags::collisions(&self.conn)
    }

    pub fn tags_merge(
        &self,
        caller: &Pen,
        from: &str,
        to: &str,
        dry_run: bool,
    ) -> Result<store::tags::MergeReport> {
        store::tags::merge_tags(&self.conn, caller, from, to, dry_run)
    }

    pub fn reembed(&self) -> Result<maintain::Report> {
        maintain::reembed(&self.conn, &self.vec_spec(), &self.cfg.instruction)
    }

    pub fn next_encode(
        &self,
        skip: &std::collections::HashSet<String>,
    ) -> Result<Option<encode::Entry>> {
        encode::next(&self.conn, skip)
    }

    pub fn claim_encode(&self, keyslug: &str) -> Result<Option<encode::Claim>> {
        encode::claim(&self.conn, keyslug)
    }

    pub fn settle_encode(&self, claim: &encode::Claim, vector: &[f32]) -> Result<()> {
        encode::settle_encoded(&self.conn, claim, vector)
    }

    pub fn settle_encode_chunks(
        &self,
        claim: &encode::Claim,
        chunks: &[String],
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        encode::settle_chunks(&self.conn, claim, chunks, vectors)
    }

    pub fn refill(&self, skip: &std::collections::HashSet<String>) -> Result<usize> {
        let mut queued = 0;
        for (keyslug, content) in encode::missing(&self.conn)? {
            if skip.contains(&keyslug) {
                continue;
            }
            encode::enqueue(&self.conn, &keyslug, &content, encode::PRIORITY_BULK)?;
            queued += 1;
        }
        Ok(queued)
    }

    pub fn encode_pending(&self) -> Result<i64> {
        encode::pending(&self.conn)
    }

    pub fn encode_counts(&self) -> Result<encode::Counts> {
        encode::counts(&self.conn)
    }

    pub fn encode_document(&self, key: &Key) -> Result<bool> {
        let keyslug = crate::store::links::Kind::Memory.keyslug(key);
        self.encoder
            .with(|e| encode::encode_one(&self.conn, e, &keyslug))
    }

    pub fn links_of(&self, key: &Key) -> Result<Vec<links::Link>> {
        let mem = self.show(key)?;
        links::links_of(&self.conn, &mem.key)
    }

    pub fn relate(&self, caller: &Pen, a: &Key, b: &Key, why: &str) -> Result<links::LinkChange> {
        links::relate(&self.conn, a, b, why, caller)
    }

    pub fn unrelate(&self, caller: &Pen, a: &Key, b: &Key) -> Result<links::UnlinkOutcome> {
        links::unrelate(&self.conn, a, b, caller)
    }

    pub fn note_rebuild_finished(&self) -> Result<()> {
        maintain::note_rebuild_finished(&self.conn)
    }

    pub fn claim_acquire(
        &self,
        name: &str,
        owner: &Pen,
        ttl_seconds: Option<i64>,
    ) -> Result<claim::Acquire> {
        claim::acquire(&self.conn, name, owner, ttl_seconds)
    }

    pub fn claim_release(
        &self,
        name: &str,
        actor: &Pen,
        reason: Option<&str>,
    ) -> Result<claim::Release> {
        claim::release_by(&self.conn, name, actor, reason)
    }

    pub fn claim_revocations(
        &self,
        name: Option<&str>,
        limit: i64,
    ) -> Result<Vec<claim::Revocation>> {
        claim::revocations(&self.conn, name, limit)
    }

    pub fn claims(&self, name: Option<&str>) -> Result<Vec<claim::Claim>> {
        match name {
            Some(n) => Ok(claim::get(&self.conn, n)?.into_iter().collect()),
            None => claim::list(&self.conn),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MissFacts {
    pub store: String,
    pub memories: i64,
    pub schema: i32,
    pub versions: i64,
    pub newest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    struct Blocking {
        entered: std::sync::Mutex<Option<mpsc::Sender<()>>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }

    impl Embedder for Blocking {
        fn dim(&self) -> usize {
            2
        }
        fn model_id(&self) -> &str {
            "blocking-test"
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            if texts.iter().any(|t| t.contains("written")) {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    tx.send(()).expect("signal that the writer entered embed");
                }
                self.release
                    .lock()
                    .unwrap()
                    .recv()
                    .expect("writer released");
            }
            Ok(vec![vec![0.0, 1.0]; texts.len()])
        }
    }

    #[test]
    fn the_encoder_does_not_serialize_its_callers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::from_root(dir.path());
        paths.ensure().expect("store root");
        let cfg = Config::default();
        let spec = crate::model::Spec::from_config(&cfg, &paths);
        let encoder = Encoder::new(spec, cfg);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        encoder.inject(Box::new(Blocking {
            entered: std::sync::Mutex::new(Some(entered_tx)),
            release: std::sync::Mutex::new(release_rx),
        }));

        let writer = Arc::clone(&encoder);
        let writing =
            std::thread::spawn(move || writer.with(|e| e.embed_one("a document being written")));
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the writer entered its embed");

        let reader = Arc::clone(&encoder);
        let (read_tx, read_rx) = mpsc::channel();
        let reading = std::thread::spawn(move || {
            let result = reader.with(|e| e.embed_one("a query being searched"));
            let _ = read_tx.send(result);
        });

        let result = match read_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(result) => result,
            Err(_) => {
                let _ = release_tx.send(());
                let _ = writing.join();
                let _ = reading.join();
                panic!(
                    "the read waited for the write's embed: the encoder is serializing them again"
                );
            }
        };
        let _ = release_tx.send(());
        result.expect("the read's own embed");
        writing
            .join()
            .expect("the writer's thread")
            .expect("its embed");
        reading.join().expect("the reader's thread");
    }
}
