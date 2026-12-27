use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::memory::get;
use super::{Memory, MergeOutcome, Patch};
use crate::error::{Error, Result};
use crate::index;
use crate::names::{Key, Pen};
use crate::store::links::Kind;
use crate::store::{encode, links, pen, rules, slug, tags, version};

fn taken_variants(conn: &Connection, base: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT key FROM memory WHERE key LIKE ?1")?;
    let rows = stmt.query_map(params![format!("{base}%")], |r| r.get::<_, String>(0))?;
    let mut set = HashSet::new();
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

fn resolve_key(conn: &Connection, mem: &Memory) -> Result<Key> {
    if !mem.key.is_empty() {
        return Ok(Key::slug(&mem.key));
    }
    let base = slug::slugify(&mem.title);
    Ok(Key::slug(&slug::unique_slug(
        &base,
        &taken_variants(conn, &base)?,
    )))
}

fn non_self_links(key: &str, body: &str) -> Vec<(links::Kind, String)> {
    links::extract_links(body)
        .into_iter()
        .filter(|(kind, target)| !(*kind == links::Kind::Memory && target == key))
        .collect()
}

fn reply_link((_kind, target): (links::Kind, String)) -> String {
    target
}

pub(in crate::store) fn write_links(
    conn: &Connection,
    id: i64,
    key: &str,
    body: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM memory_link WHERE from_id = ?1 AND rel = 'see'",
        params![id],
    )?;
    for (kind, target) in non_self_links(key, body) {
        conn.execute(
            "INSERT OR IGNORE INTO memory_link (from_id, to_key, to_type, rel)
             VALUES (?1, ?2, ?3, 'see')",
            params![id, target, kind.as_str()],
        )?;
    }
    Ok(())
}

pub fn add(conn: &Connection, mem: &Memory) -> Result<(i64, Key)> {
    check_body(&mem.body)?;
    if let Some(stamp) = &mem.keep_until {
        crate::store::clock::canonical(conn, stamp)?;
    }
    let mem = mem.clone();
    if let Some(author) = &mem.asserted_by {
        super::pen_authority::ensure_writable(conn, author)?;
    }
    let (id, key, _, _) = add_impl(conn, &mem, None, None)?;
    Ok((id, key))
}

pub const MAX_BODY_CHARS: usize = 8_000;

fn check_body(body: &str) -> Result<()> {
    let len = body.chars().count();
    if len > MAX_BODY_CHARS {
        return Err(Error::TooLarge(format!(
            "body too long: {len} chars (limit {MAX_BODY_CHARS}); a memory is one tightly scoped \
             subject, not a payload — split it across scoped memories and link them"
        )));
    }
    Ok(())
}

pub(in crate::store) fn may_write(
    conn: &Connection,
    _key: &str,
    caller: Option<&Pen>,
) -> Result<()> {
    if let Some(caller) = caller {
        super::pen_authority::ensure_writable(conn, caller)?;
    }
    Ok(())
}

fn add_impl(
    conn: &Connection,
    mem: &Memory,
    note: Option<&str>,
    expected: Option<i64>,
) -> Result<(i64, Key, bool, Option<i64>)> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let out = add_in_tx(&tx, mem, note, expected)?;
    tx.commit()?;
    Ok(out)
}

fn add_in_tx(
    tx: &rusqlite::Transaction<'_>,
    mem: &Memory,
    note: Option<&str>,
    expected: Option<i64>,
) -> Result<(i64, Key, bool, Option<i64>)> {
    let conn = &**tx;
    let key = resolve_key(conn, mem)?;
    let expired: Option<(i64, Option<i64>)> = conn
        .query_row(
            "SELECT id, subject_id FROM memory
              WHERE key = ?1 AND keep_until IS NOT NULL AND keep_until <= datetime('now')",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, subject_id)) = expired {
        version::erase(tx, Kind::Memory, &key)?;
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        index::vec::purge(tx, id)?;
        encode::forget(tx, &crate::store::links::Kind::Memory.keyslug(&key))?;
        if let Some(subject_id) = subject_id {
            super::subject::refresh_embedding(tx, subject_id)?;
        }
    }
    let prepared = prepare(conn, mem, note)?;
    let queued = prepared.changes_document(mem);
    if let Some(current) = check_expected_version(conn, &prepared.key, expected)? {
        return Ok((0, prepared.key, false, Some(current)));
    }
    let id = apply(conn, mem, &prepared)?;
    Ok((id, prepared.key, queued, None))
}

fn check_expected_version(
    conn: &Connection,
    key: &str,
    expected: Option<i64>,
) -> Result<Option<i64>> {
    let Some(want) = expected else {
        return Ok(None);
    };
    let current = live_version(conn, key)?;
    Ok((current != want).then_some(current))
}

pub fn live_version(conn: &Connection, key: &str) -> Result<i64> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory WHERE key = ?1)",
        params![key],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(n), 0) + 1 FROM memory_version WHERE type = ?1 AND key = ?2",
        params![Kind::Memory.as_str(), key],
        |r| r.get(0),
    )?)
}

pub const PROTECTED: &str = "protected";

fn is_protected(tags: &[String]) -> bool {
    tags.iter().any(|t| t.eq_ignore_ascii_case(PROTECTED))
}

pub(in crate::store) fn guard_protected(
    conn: &Connection,
    key: &str,
    was: &[String],
    patch: &Patch,
    writer: Option<&Pen>,
) -> Result<()> {
    let becomes = patch.tags.as_ref().is_some_and(|t| is_protected(t));
    if !is_protected(was) && !becomes {
        return Ok(());
    }
    let Some(claim) = crate::store::claim::get(conn, key)? else {
        return Err(Error::Invalid(format!(
            "`{key}` is PROTECTED: take the lease first (`claim_acquire name={key}`), write, then \
             release. A protected memory is writable only under a live lease."
        )));
    };
    if !claim.live {
        return Err(Error::Invalid(format!(
            "`{key}` is PROTECTED and its lease lapsed at {} (held by `{}`). Take it again.",
            claim.expires_at, claim.owner
        )));
    }
    if let Some(writer) = writer.filter(|w| !claim.owner.eq_ignore_ascii_case(w.as_str())) {
        return Err(Error::Invalid(format!(
            "`{key}` is PROTECTED and leased by `{}` until {}; `{writer}` does not hold it.",
            claim.owner, claim.expires_at
        )));
    }
    Ok(())
}

pub(in crate::store) fn guard_protected_lease(
    conn: &Connection,
    key: &str,
    writer: Option<&Pen>,
) -> Result<()> {
    let Some(mem) = get(conn, key)? else {
        return Ok(());
    };
    if !is_protected(&mem.tags) {
        return Ok(());
    }
    match crate::store::claim::get(conn, key)? {
        Some(claim) if claim.live => match writer {
            Some(w) if claim.owner.eq_ignore_ascii_case(w.as_str()) => Ok(()),
            Some(w) => Err(Error::Invalid(format!(
                "`{key}` is PROTECTED and leased by `{}` until {}; `{w}` does not hold it. A live lease \
                 held by someone else is not permission to delete.",
                claim.owner, claim.expires_at
            ))),
            None => Ok(()),
        },
        Some(claim) => Err(Error::Invalid(format!(
            "`{key}` is PROTECTED and its lease lapsed at {} (held by `{}`). Take it again.",
            claim.expires_at, claim.owner
        ))),
        None => Err(Error::Invalid(format!(
            "`{key}` is PROTECTED: take the lease first (`claim_acquire name={key}`), delete, then \
             release."
        ))),
    }
}

pub fn merge(conn: &Connection, patch: &Patch) -> Result<MergeOutcome> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let out = merge_in_tx(&tx, patch)?;
    tx.commit()?;
    Ok(out)
}

pub(in crate::store) fn merge_in_tx(
    tx: &rusqlite::Transaction<'_>,
    patch: &Patch,
) -> Result<MergeOutcome> {
    let conn = &**tx;
    let probe = Memory {
        key: patch.key.clone().unwrap_or_default(),
        title: patch.title.clone().unwrap_or_default(),
        ..Default::default()
    };
    let key = resolve_key(conn, &probe)?;
    let now = crate::store::clock::now(conn)?;
    let existing =
        get(conn, &key)?.filter(|m| crate::store::clock::live(m.keep_until.as_deref(), &now));
    let prior_links: HashSet<String> = existing
        .as_ref()
        .map(|m| {
            non_self_links(key.as_str(), &m.body)
                .into_iter()
                .map(reply_link)
                .collect()
        })
        .unwrap_or_default();
    let was_tags = existing
        .as_ref()
        .map(|m| m.tags.clone())
        .unwrap_or_default();
    let writer = patch.acted_by.as_ref();
    let ctx = rules::WriteCtx {
        conn,
        patch,
        key: &key,
        existing: existing.as_ref(),
        was_tags: &was_tags,
        writer,
    };
    rules::run(rules::Phase::Pre, &ctx)?;
    may_write(conn, &key, writer)?;

    let (mem, created) = document(&ctx)?;
    let after = rules::WriteCtx { ..ctx };
    rules::run(rules::Phase::Post, &after)?;
    if let Some(id) = patch.from_record {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM record WHERE id = ?1)",
            params![id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::Invalid(format!(
                "`from_record` names no record: {id} — cite an existing record id or omit it"
            )));
        }
    }

    let explicit_subject = patch
        .subject_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty());
    let subjects_before = if explicit_subject {
        Some(subject_count(conn)?)
    } else {
        None
    };
    let (_id, key, queued, conflict) = add_in_tx(
        tx,
        &mem,
        patch.version_note.as_deref(),
        patch.expected_version,
    )?;
    let (subject_id, subject_key) = if conflict.is_some() {
        (None, None)
    } else {
        conn.query_row(
            "SELECT m.subject_id, (SELECT key FROM subject WHERE id = m.subject_id)
               FROM memory m WHERE key = ?1",
            params![key.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
    };
    let subject_created = if conflict.is_none()
        && let Some(before) = subjects_before
    {
        subject_count(conn)? > before
    } else {
        false
    };
    let style = if conflict.is_none() && !crate::store::style::is_identity(&key) {
        crate::store::style::style_hint(&mem.body)
    } else {
        None
    };
    let links = if conflict.is_some() {
        Vec::new()
    } else {
        non_self_links(key.as_str(), &mem.body)
            .into_iter()
            .map(reply_link)
            .filter(|link| !prior_links.contains(link))
            .collect()
    };
    Ok(MergeOutcome {
        key,
        created: created && conflict.is_none(),
        queued,
        body_chars: mem.body.chars().count(),
        links,
        conflict,
        style,
        from_record: mem.from_record,
        subject_id,
        subject_key,
        subject_created,
        embedding: None,
        subject_match: None,
    })
}

fn subject_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT count(*) FROM subject", [], |r| r.get(0))?)
}

fn document(ctx: &rules::WriteCtx<'_>) -> Result<(Memory, bool)> {
    let old = ctx.existing;
    let patch = ctx.patch;
    let title = patch
        .title
        .clone()
        .or_else(|| old.map(|o| o.title.clone()))
        .unwrap_or_default();
    let body = patch
        .body
        .clone()
        .or_else(|| old.map(|o| o.body.clone()))
        .unwrap_or_default();
    check_body(&body)?;
    let tags = patch
        .tags
        .clone()
        .or_else(|| old.map(|o| o.tags.clone()))
        .unwrap_or_default();
    let source = match &patch.source {
        Some(s) => (!s.trim().is_empty()).then(|| s.clone()),
        None => old.and_then(|o| o.source.clone()),
    };
    let origin = match (&patch.origin, old) {
        (None, old) => old.and_then(|o| o.origin.clone()),
        (Some(s), None) => (!s.trim().is_empty()).then(|| s.clone()),
        (Some(s), Some(_)) => Some(s.clone()),
    };
    let asserted_by = match old {
        Some(o) => o.asserted_by.clone(),
        None => patch.asserted_by.clone(),
    };
    let edited_by = patch.acted_by.clone().or_else(|| match old {
        Some(o) => o.edited_by.clone(),
        None => patch.asserted_by.clone(),
    });
    let keep_until = match &patch.keep_until {
        Some(stamp) if stamp.trim().is_empty() => None,
        Some(stamp) => Some(crate::store::clock::canonical(ctx.conn, stamp)?),
        None => old.and_then(|o| o.keep_until.clone()),
    };
    Ok((
        Memory {
            key: Key::slug(ctx.key),
            title,
            body,
            tags,
            source,
            asserted_by,
            edited_by,
            origin,
            keep_until,
            from_record: patch
                .from_record
                .or_else(|| old.and_then(|o| o.from_record)),
            subject_key: patch.subject_key.clone(),
            subject_id: patch.subject_id,
            ..Default::default()
        },
        old.is_none(),
    ))
}

type PreparedRow = (i64, String, String, Option<String>);

struct Prepared {
    pub(in crate::store) key: Key,
    existing: Option<PreparedRow>,
    note: Option<String>,
}

impl Prepared {
    fn changes_document(&self, mem: &Memory) -> bool {
        match &self.existing {
            None => true,
            Some((_, title, body, keep_until)) => {
                title != &mem.title || body != &mem.body || keep_until != &mem.keep_until
            }
        }
    }
}

fn prepare(conn: &Connection, mem: &Memory, note: Option<&str>) -> Result<Prepared> {
    let key = resolve_key(conn, mem)?;
    let existing: Option<PreparedRow> = conn
        .query_row(
            "SELECT id, title, body, keep_until FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(Prepared {
        key,
        existing,
        note: note.map(str::to_string),
    })
}

fn apply(tx: &Connection, mem: &Memory, prepared: &Prepared) -> Result<i64> {
    let pending = prepared.changes_document(mem);
    let old_subject: Option<i64> = match prepared.existing {
        Some((id, _, _, _)) => tx.query_row(
            "SELECT subject_id FROM memory WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?,
        None => None,
    };
    let (id, subject_id) = match prepared.existing {
        Some((id, _, _, _)) => {
            let subject_id =
                super::subject::for_rewrite(tx, id, mem.subject_key.as_deref(), mem.subject_id)?;
            if pending {
                version::snapshot(
                    tx,
                    Kind::Memory,
                    id,
                    &prepared.key,
                    prepared.note.as_deref(),
                )?;
            }
            update_row(tx, id, mem, subject_id)?;
            (id, subject_id)
        }
        None => {
            let subject_id =
                super::subject::for_create(tx, mem.subject_key.as_deref(), mem.subject_id)?;
            (insert_row(tx, &prepared.key, mem, subject_id)?, subject_id)
        }
    };
    write_links(tx, id, &prepared.key, &mem.body)?;
    if pending {
        encode::enqueue_memory(
            tx,
            &prepared.key,
            &mem.title,
            &mem.body,
            encode::PRIORITY_LIVE,
        )?;
    }
    if let Some(old) = old_subject.filter(|old| Some(*old) != subject_id) {
        super::subject::refresh_embedding(tx, old)?;
    }
    if let Some(subject_id) = subject_id {
        super::subject::refresh_embedding(tx, subject_id)?;
    }
    Ok(id)
}

fn ensure_pen(conn: &Connection, name: &Pen) -> Result<()> {
    if pen::id(conn, name)?.is_some() {
        return Ok(());
    }
    name.ensure_ascii()?;
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
        params![name],
    )?;
    Ok(())
}

fn update_row(tx: &Connection, id: i64, mem: &Memory, subject_id: Option<i64>) -> Result<()> {
    tx.execute(
        "UPDATE memory
            SET title = ?2, body = ?3, tags = ?4, source = ?5,
                asserted_by = COALESCE(?7, asserted_by),
                origin = COALESCE(?8, origin),
                edited_by = COALESCE(?9, ?7, edited_by),
                updated = COALESCE(NULLIF(?6, ''), datetime('now')),
                keep_until = ?10,
                from_record = ?11,
                subject_id = ?12
          WHERE id = ?1",
        params![
            id,
            mem.title,
            mem.body,
            tags::encode(&mem.tags),
            mem.source,
            mem.updated,
            mem.asserted_by,
            mem.origin,
            mem.edited_by,
            mem.keep_until,
            mem.from_record,
            subject_id,
        ],
    )?;
    Ok(())
}

fn insert_row(tx: &Connection, key: &str, mem: &Memory, subject_id: Option<i64>) -> Result<i64> {
    if let Some(name) = mem.asserted_by.as_ref() {
        ensure_pen(tx, name)?;
    }
    tx.execute(
        "INSERT INTO memory (key, title, body, tags, source, created, updated, asserted_by, origin,
                            edited_by, keep_until, from_record, subject_id)
         VALUES (?1, ?2, ?3, ?4, ?5,
                 COALESCE(NULLIF(?6, ''), datetime('now')),
                 COALESCE(NULLIF(?7, ''), datetime('now')),
                 COALESCE(?8, 'anonymous'), ?9,
                 COALESCE(?10, ?8, 'anonymous'), ?11, ?12, ?13)",
        params![
            key,
            mem.title,
            mem.body,
            tags::encode(&mem.tags),
            mem.source,
            mem.created,
            mem.updated,
            mem.asserted_by,
            mem.origin,
            mem.edited_by,
            mem.keep_until,
            mem.from_record,
            subject_id,
        ],
    )?;
    Ok(tx.last_insert_rowid())
}
