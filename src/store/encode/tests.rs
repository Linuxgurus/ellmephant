use super::*;
use crate::config::Paths;
use crate::db;
use crate::embed::HashEmbedder;
use crate::error::Error;
use crate::store::Memory;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::from_root(dir.path());
    let conn = db::open(&paths).expect("open");
    (dir, conn)
}

fn mem(key: &str, body: &str) -> Memory {
    Memory {
        key: crate::names::Key::new(key).unwrap(),
        title: key.to_string(),
        body: body.to_string(),
        ..Default::default()
    }
}

fn slug(key: &str) -> String {
    Kind::Memory.keyslug(key)
}

fn none() -> std::collections::HashSet<String> {
    std::collections::HashSet::new()
}

fn queue_owed(conn: &Connection, embedder: &dyn Embedder, key: &str, body: &str) {
    let _ = embedder;
    crate::store::add(conn, &mem(key, body)).expect("add");
}

fn id_of(conn: &Connection, key: &str) -> i64 {
    conn.query_row("SELECT id FROM memory WHERE key = ?1", params![key], |r| {
        r.get(0)
    })
    .expect("row id")
}

#[test]
fn a_keyslug_says_which_table_and_which_name() {
    assert_eq!(Kind::Memory.keyslug("sessions"), "memory:sessions");
    assert_eq!(Kind::Project.keyslug("sessions"), "project:sessions");
    assert_eq!(
        Kind::from_keyslug("project:sessions"),
        Some((Kind::Project, "sessions"))
    );
    assert_eq!(
        Kind::from_keyslug("memory:sessions"),
        Some((Kind::Memory, "sessions"))
    );
    assert_eq!(Kind::from_keyslug("sessions"), None, "no type, no keyslug");
    assert_eq!(
        Kind::from_keyslug("prj:sessions"),
        None,
        "prj is a reference, not a table"
    );
    assert_eq!(
        Kind::from_keyslug("memory:"),
        None,
        "an empty key names nothing"
    );
}

#[test]
fn enqueue_coalesces_into_one_entry_for_the_latest_text() {
    let (_d, conn) = store();
    enqueue(&conn, &slug("a"), "doc-1", PRIORITY_LIVE).unwrap();
    enqueue(&conn, &slug("a"), "doc-2", PRIORITY_LIVE).unwrap();

    assert_eq!(
        pending(&conn).unwrap(),
        1,
        "a re-enqueue is not a second job"
    );
    let entry = next(&conn, &none()).unwrap().expect("an entry");
    assert_eq!(entry.keyslug, slug("a"));
    assert_eq!(
        entry.content, "doc-2",
        "the LATEST text is what gets embedded"
    );
}

#[test]
fn bulk_sorts_behind_live_work_and_never_demotes_it() {
    let (_d, conn) = store();
    enqueue(&conn, &slug("bulk"), "doc", PRIORITY_BULK).unwrap();
    enqueue(&conn, &slug("live"), "doc", PRIORITY_LIVE).unwrap();
    assert_eq!(
        next(&conn, &none()).unwrap().unwrap().keyslug,
        slug("live"),
        "a live write goes first"
    );

    enqueue(&conn, &slug("live"), "doc-2", PRIORITY_BULK).unwrap();
    let live = next(&conn, &none()).unwrap().unwrap();
    assert_eq!(live.keyslug, slug("live"));
    assert_eq!(live.priority, PRIORITY_LIVE, "priority is never demoted");
    assert_eq!(live.content, "doc-2", "but the text is the newest one");
}

#[test]
fn encode_one_writes_the_vector_and_settles_the_entry() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");
    let id = id_of(&conn, "a");
    assert!(
        index::vec::get(&conn, id).unwrap().is_none(),
        "precondition"
    );

    assert!(encode_one(&conn, &embedder, &slug("a")).unwrap());

    assert_eq!(pending(&conn).unwrap(), 0, "the entry settled");
    assert!(
        index::vec::get(&conn, id).unwrap().is_some(),
        "the vector landed"
    );
}

#[test]
fn encode_one_reports_no_work_for_an_unknown_or_settled_keyslug() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");

    assert!(encode_one(&conn, &embedder, &slug("a")).unwrap());
    assert!(
        !encode_one(&conn, &embedder, &slug("a")).unwrap(),
        "the entry is gone, so there is nothing to do"
    );
    assert!(!encode_one(&conn, &embedder, &slug("never-queued")).unwrap());
    assert_eq!(pending(&conn).unwrap(), 0);
}

#[test]
fn an_entry_that_moved_on_is_not_settled_by_the_job_that_claimed_it() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");
    let claimed = claim(&conn, &slug("a")).unwrap().expect("a claim");
    let claimed_content = claimed.doc().to_string();

    enqueue(&conn, &slug("a"), "newer text", PRIORITY_LIVE).unwrap();

    settle(&conn, &slug("a"), &claimed_content).unwrap();
    assert_eq!(pending(&conn).unwrap(), 1, "the newer text is still owed");
    assert_eq!(next(&conn, &none()).unwrap().unwrap().content, "newer text");

    settle(&conn, &slug("a"), "newer text").unwrap();
    assert_eq!(pending(&conn).unwrap(), 0);
}

#[test]
fn an_entry_whose_row_is_gone_is_dropped_rather_than_left_haunting_the_queue() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    enqueue(&conn, &slug("ghost"), "nothing", PRIORITY_LIVE).unwrap();

    assert!(!encode_one(&conn, &embedder, &slug("ghost")).unwrap());
    assert_eq!(pending(&conn).unwrap(), 0, "nothing to embed, nothing owed");
}

#[test]
fn project_and_memory_documents_are_queued_owed_and_claimed() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    crate::store::project::upsert(
        &conn,
        &crate::store::project::Project {
            key: "sessions".into(),
            title: "Sessions".into(),
            goal: "keep handoff".into(),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    enqueue(&conn, "project:sessions", "project doc", PRIORITY_LIVE).unwrap();
    crate::store::add(&conn, &mem("a", "doc")).unwrap();
    assert_eq!(owed(&conn).unwrap(), 2, "both kinds owe a vector");

    let project_claim = claim(&conn, "project:sessions")
        .unwrap()
        .expect("project claim");
    assert_eq!(project_claim.doc(), "project doc");
    let vector = embedder.embed_one(project_claim.doc()).unwrap();
    settle_encoded(&conn, &project_claim, &vector).unwrap();
    assert_eq!(pending(&conn).unwrap(), 1);
    assert!(
        index::vec::get(&conn, project_claim.id).unwrap().is_some(),
        "the settle wrote the project vector under the claimed id"
    );
    assert_eq!(index::vec::count_of(&conn, "project").unwrap(), 1);
    drain(&conn, &embedder, 10).unwrap();
    assert_eq!(pending(&conn).unwrap(), 0);
    assert_eq!(index::vec::count_of(&conn, "memory").unwrap(), 1);

    let p = Projection {
        stale: false,
        owed: 0,
        recorded: true,
        projects_never_embedded: false,
    };
    assert_eq!(p.verdict(1, 40), "current");
    let p = Projection {
        stale: false,
        owed: 0,
        recorded: false,
        projects_never_embedded: false,
    };
    assert_eq!(p.verdict(0, 0), "unrecorded");
}

#[test]
fn an_unaddressable_keyslug_is_dropped() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    enqueue(&conn, "rubbish", "nothing", PRIORITY_LIVE).unwrap();

    assert!(!encode_one(&conn, &embedder, "rubbish").unwrap());
    assert_eq!(pending(&conn).unwrap(), 0);
}

#[test]
fn drain_empties_the_queue_and_reports_how_much_it_did() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");
    queue_owed(&conn, &embedder, "b", "beta");
    queue_owed(&conn, &embedder, "c", "gamma");

    assert_eq!(pending(&conn).unwrap(), 3);
    assert_eq!(drain(&conn, &embedder, 10).unwrap(), 3);
    assert_eq!(pending(&conn).unwrap(), 0);
    for key in ["a", "b", "c"] {
        assert!(
            index::vec::get(&conn, id_of(&conn, key)).unwrap().is_some(),
            "{key} is searchable"
        );
    }
    assert_eq!(drain(&conn, &embedder, 10).unwrap(), 0);
}

#[test]
fn drain_claims_and_embeds_in_batches() {
    struct Recorder {
        inner: HashEmbedder,
        sizes: std::sync::Mutex<Vec<usize>>,
    }
    impl Embedder for Recorder {
        fn dim(&self) -> usize {
            self.inner.dim()
        }
        fn model_id(&self) -> &str {
            self.inner.model_id()
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            self.sizes.lock().unwrap().push(texts.len());
            self.inner.embed(texts)
        }
    }

    let (_d, conn) = store();
    let embedder = Recorder {
        inner: HashEmbedder::new(8),
        sizes: std::sync::Mutex::new(Vec::new()),
    };
    for key in ["a", "b", "c", "d", "e"] {
        queue_owed(&conn, &embedder, key, &format!("body {key}"));
    }

    assert_eq!(drain(&conn, &embedder, 3).unwrap(), 3);
    assert_eq!(*embedder.sizes.lock().unwrap(), vec![3]);
    assert_eq!(pending(&conn).unwrap(), 2);

    assert_eq!(drain(&conn, &embedder, 10).unwrap(), 2);
    assert_eq!(*embedder.sizes.lock().unwrap(), vec![3, 2]);
    assert_eq!(pending(&conn).unwrap(), 0);

    for key in ["a", "b", "c", "d", "e"] {
        let want = HashEmbedder::new(8)
            .embed_one(&projection::embed_document(
                key,
                key,
                &format!("body {key}"),
            ))
            .unwrap();
        assert_eq!(
            index::vec::get(&conn, id_of(&conn, key)).unwrap().unwrap(),
            want,
            "{key} has the vector for its current text"
        );
    }
}

#[test]
fn a_batch_failure_falls_back_so_one_bad_document_does_not_poison_the_rest() {
    struct Picky {
        inner: HashEmbedder,
    }
    impl Embedder for Picky {
        fn dim(&self) -> usize {
            self.inner.dim()
        }
        fn model_id(&self) -> &str {
            "picky"
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            if texts.iter().any(|t| t.contains("poison")) {
                return Err(Error::Config("poisoned batch".into()));
            }
            self.inner.embed(texts)
        }
    }

    let (_d, conn) = store();
    let embedder = Picky {
        inner: HashEmbedder::new(8),
    };
    queue_owed(&conn, &embedder, "good", "healthy");
    queue_owed(&conn, &embedder, "bad", "poison");
    queue_owed(&conn, &embedder, "also-good", "fine");

    assert_eq!(drain(&conn, &embedder, 10).unwrap(), 3);
    assert_eq!(pending(&conn).unwrap(), 1);
    assert_eq!(next(&conn, &none()).unwrap().unwrap().keyslug, slug("bad"));
    assert!(
        index::vec::get(&conn, id_of(&conn, "good"))
            .unwrap()
            .is_some()
    );
    assert!(
        index::vec::get(&conn, id_of(&conn, "also-good"))
            .unwrap()
            .is_some()
    );
    assert!(
        index::vec::get(&conn, id_of(&conn, "bad"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn claim_batch_skips_ghosts_and_respects_the_limit() {
    let (_d, conn) = store();
    let real = HashEmbedder::new(8);
    for key in ["a", "b", "c"] {
        queue_owed(&conn, &real, key, &format!("body {key}"));
    }
    enqueue(&conn, &slug("ghost"), "nothing", 0).unwrap();

    let claims = claim_batch(&conn, &none(), 2).unwrap();
    assert_eq!(claims.len(), 2);
    assert!(
        claims.iter().all(|claim| claim.keyslug() != slug("ghost")),
        "the ghost was dropped, not claimed"
    );
    assert_eq!(pending(&conn).unwrap(), 3);

    let skip: std::collections::HashSet<String> = claims
        .iter()
        .map(|claim| claim.keyslug().to_string())
        .collect();
    let rest = claim_batch(&conn, &skip, 10).unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(pending(&conn).unwrap(), 3);
}

#[test]
fn claim_and_settle_carry_a_job_across_the_embed() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");

    let claimed = claim(&conn, &slug("a")).unwrap().expect("a claim");
    let vector = embedder.embed_one(claimed.doc()).unwrap();
    settle_encoded(&conn, &claimed, &vector).unwrap();
    assert_eq!(pending(&conn).unwrap(), 0);
    assert!(index::vec::get(&conn, id_of(&conn, "a")).unwrap().is_some());
}

#[test]
fn a_failed_embed_keeps_its_entry_so_the_staleness_stays_visible() {
    struct Broken;
    impl Embedder for Broken {
        fn dim(&self) -> usize {
            8
        }
        fn model_id(&self) -> &str {
            "broken"
        }
        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(Error::Config("no vector for you".into()))
        }
    }

    let (_d, conn) = store();
    let real = HashEmbedder::new(8);
    queue_owed(&conn, &real, "a", "alpha");
    let id = id_of(&conn, "a");
    drain(&conn, &real, 10).unwrap();
    let current = index::vec::get(&conn, id).unwrap().expect("indexed");
    assert_eq!(missing(&conn).unwrap().len(), 0, "nothing is missing");

    crate::store::add(&conn, &mem("a", "alpha, revised")).unwrap();
    assert_eq!(drain(&conn, &Broken, 10).unwrap(), 1);

    assert_eq!(
        index::vec::get(&conn, id).unwrap().unwrap(),
        current,
        "the vector still describes the previous text"
    );
    assert_eq!(
        missing(&conn).unwrap().len(),
        0,
        "and the refill rule cannot see it, because a vector exists"
    );
    assert_eq!(pending(&conn).unwrap(), 1, "the debt stays on the books");
    assert_eq!(
        next(&conn, &none()).unwrap().unwrap().content,
        projection::embed_document("a", "a", "alpha, revised"),
        "the entry names the text that is owed"
    );

    assert_eq!(drain(&conn, &real, 10).unwrap(), 1);
    assert_eq!(pending(&conn).unwrap(), 0);
    assert_ne!(index::vec::get(&conn, id).unwrap().unwrap(), current);
}

#[test]
fn the_queue_steps_over_a_document_that_has_just_failed() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);
    queue_owed(&conn, &embedder, "a", "alpha");
    queue_owed(&conn, &embedder, "b", "beta");

    let head = next(&conn, &none()).unwrap().unwrap();
    let mut skip = std::collections::HashSet::new();
    skip.insert(head.keyslug.clone());
    let after = next(&conn, &skip).unwrap().expect("the next document");
    assert_ne!(after.keyslug, head.keyslug);
    assert_eq!(pending(&conn).unwrap(), 2, "nothing was removed");
    assert_eq!(drain(&conn, &embedder, 10).unwrap(), 2);
}

#[test]
fn counts_reports_the_backlog_and_the_oldest_wait() {
    let (_d, conn) = store();
    let _embedder = HashEmbedder::new(8);

    assert_eq!(
        counts(&conn).unwrap(),
        Counts::default(),
        "an empty queue is zeroes and no age at all"
    );

    crate::store::add(&conn, &mem("a", "alpha")).unwrap();
    let c = counts(&conn).unwrap();
    assert_eq!(c.pending, 1);
    assert_eq!(
        c.oldest_s,
        Some(0),
        "queued this second, so zero seconds old"
    );
    assert_eq!(pending(&conn).unwrap(), c.pending, "the heads agree");
}

#[test]
fn missing_names_the_documents_that_have_no_vector() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);

    crate::store::add(&conn, &mem("a", "alpha")).unwrap();
    assert_eq!(
        missing(&conn).unwrap().len(),
        1,
        "written and not embedded is missing, index or no index"
    );

    drain(&conn, &embedder, 10).unwrap();
    assert_eq!(missing(&conn).unwrap().len(), 0, "all indexed");

    conn.execute(
        "DELETE FROM document_vec WHERE vector_id = ?1",
        [id_of(&conn, "a")],
    )
    .unwrap();
    let m = missing(&conn).unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].0, slug("a"), "the keyslug, not the bare key");
    assert!(
        m[0].1.contains("alpha"),
        "and the rendered text, so the queue needs no truth read"
    );
}

#[test]
fn a_write_queues_the_document_and_writes_no_vector() {
    let (_d, conn) = store();
    let embedder = HashEmbedder::new(8);

    crate::store::add(&conn, &mem("a", "alpha")).unwrap();

    assert_eq!(pending(&conn).unwrap(), 1, "the write queued a document");
    assert!(
        index::vec::get(&conn, id_of(&conn, "a")).unwrap().is_none(),
        "nothing has been embedded yet"
    );
    assert_eq!(
        next(&conn, &none()).unwrap().unwrap().keyslug,
        slug("a"),
        "and the entry is for exactly this document"
    );

    drain(&conn, &embedder, 10).unwrap();
    let tagged = crate::store::merge(
        &conn,
        &crate::store::Patch {
            key: Some(crate::names::Key::new("a").unwrap()),
            tags: Some(vec!["k8s".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!tagged.queued, "a tag is filing, not meaning");
    assert_eq!(pending(&conn).unwrap(), 0);

    let edited = crate::store::merge(
        &conn,
        &crate::store::Patch {
            key: Some(crate::names::Key::new("a").unwrap()),
            body: Some("changed".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(edited.queued, "the body is the document");
    assert_eq!(pending(&conn).unwrap(), 1);
}
