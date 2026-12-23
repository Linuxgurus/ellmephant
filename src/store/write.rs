use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::memory::get;
use super::{Memory, MergeOutcome, Patch};
use crate::error::{Error, Result};
use crate::index;
use crate::names::{Audience, Key, Pen};
use crate::store::{audience, encode, links, pen, rules, slug, sudo, tags, version};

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

fn reply_link((kind, target): (links::Kind, String)) -> String {
    match kind {
        links::Kind::Project => format!("prj:{target}"),
        links::Kind::Memory => target,
    }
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
    let mut mem = mem.clone();
    mem.audience = audience::validated(conn, audience::effective(&mem.audience))?;
    let key = resolve_key(conn, &mem)?;
    let now = crate::store::clock::now(conn)?;
    let existing =
        get(conn, &key)?.filter(|m| crate::store::clock::live(m.keep_until.as_deref(), &now));
    if let Some(author) = &mem.asserted_by {
        super::pen_authority::ensure_writable(conn, author)?;
    }
    may_write(conn, &key, None)?;
    rules::check_addressed_author(conn, &key, &mem, existing.as_ref())?;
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

fn held_authority(conn: &Connection, caller: &Pen) -> Result<Vec<i64>> {
    Ok(sudo::reachable(conn, caller)?
        .into_iter()
        .map(|(id, _, _)| id)
        .collect())
}

pub(in crate::store) fn may_read_audience(
    conn: &Connection,
    caller: &Pen,
    audience: &Audience,
) -> Result<bool> {
    let reader = crate::store::audience::Reader::pen(caller)
        .in_tree(conn)
        .with_borrowed(conn);
    Ok(reader.sees(audience))
}

pub const COMMONS_WRITE_RULE: &str =
    "a commons row is deliberately writable by every pen, independent of visibility";

pub(in crate::store) fn may_write(
    conn: &Connection,
    key: &str,
    caller: Option<&Pen>,
) -> Result<()> {
    if let Some(caller) = caller {
        super::pen_authority::ensure_writable(conn, caller)?;
    }
    let row: Option<(Option<i64>, Audience)> = conn
        .query_row(
            "SELECT owner, audience FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((owner, audience)) = row else {
        return Ok(());
    };
    let commons = super::pen::commons_id(conn)?;
    if owner.is_some() && owner == commons {
        return Ok(());
    }
    let Some(owner_id) = owner else {
        return Err(Error::Forbidden(format!(
            "{key} has no owner: a lost-owner row is an anomaly and is not writable by any pen \
             until it is adopted; a commons row is owned by `{}`",
            super::pen::COMMONS
        )));
    };
    let Some(caller) = caller else {
        return Err(Error::Invalid(format!(
            "{key} has an owner; a write must name the pen doing it"
        )));
    };
    let caller_exact =
        pen::id(conn, caller)?.ok_or_else(|| Error::Invalid(format!("no pen named {caller}")))?;

    if caller_exact == owner_id || pen::owner(conn, Some(caller))? == Some(owner_id) {
        return Ok(());
    }
    let visible = may_read_audience(conn, caller, &audience)?;
    if !visible {
        return Err(Error::Forbidden(format!(
            "{caller} may not write {key}: it exists, its audience does not include you, and you do not own it"
        )));
    }
    if pen::is_below(conn, caller_exact, owner_id)? {
        return Ok(());
    }
    for held in held_authority(conn, caller)? {
        if held == owner_id || pen::is_below(conn, held, owner_id)? {
            return Ok(());
        }
    }

    let owner_name: String = conn.query_row(
        "SELECT name FROM pen WHERE id = ?1",
        params![owner_id],
        |r| r.get(0),
    )?;
    Err(Error::Forbidden(format!(
        "{caller} may not write {key}: it is owned by {owner_name}, and only that pen or one of its ancestors may"
    )))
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
    let expired: Option<i64> = conn
        .query_row(
            "SELECT id FROM memory
              WHERE key = ?1 AND keep_until IS NOT NULL AND keep_until <= datetime('now')",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = expired {
        version::erase(tx, &key)?;
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        index::vec::purge(tx, id)?;
        encode::forget(tx, &crate::store::links::Kind::Memory.keyslug(&key))?;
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
        params![version::MEMORY, key],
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
        next: None,
    };
    rules::run(rules::Phase::Pre, &ctx)?;
    may_write(conn, &key, writer)?;

    let (mem, created) = document(&ctx)?;
    let after = rules::WriteCtx {
        next: Some(&mem),
        ..ctx
    };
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

    let (_id, key, queued, conflict) = add_in_tx(
        tx,
        &mem,
        patch.version_note.as_deref(),
        patch.expected_version,
    )?;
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
    })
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
    let audience = match &patch.audience {
        // An explicit audience is validated as given: `Some("")` is a refusal, not
        // a request for the default public row.
        Some(spec) => audience::validated(ctx.conn, spec.as_str())?,
        None => match (patch.private, old) {
            (None, Some(o)) => audience::validated(ctx.conn, o.audience.effective())?,
            (private, _) => {
                let derived = Audience::for_write(
                    private == Some(true),
                    patch
                        .acted_by
                        .as_ref()
                        .or(patch.asserted_by.as_ref())
                        .or(old.and_then(|o| o.asserted_by.as_ref())),
                )?;
                audience::validated(ctx.conn, derived.as_str())?
            }
        },
    };
    let keep_until = match &patch.keep_until {
        Some(stamp) if stamp.trim().is_empty() => None,
        Some(stamp) => Some(crate::store::clock::canonical(ctx.conn, stamp)?),
        None => old.and_then(|o| o.keep_until.clone()),
    };
    let recheck_by = match &patch.recheck_by {
        Some(stamp) if stamp.trim().is_empty() => None,
        Some(stamp) => Some(super::consistency::normalize_recheck(stamp)?),
        None => old.and_then(|o| o.recheck_by.clone()),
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
            audience,
            keep_until,
            from_record: patch
                .from_record
                .or_else(|| old.and_then(|o| o.from_record)),
            recheck_by,
            ..Default::default()
        },
        old.is_none(),
    ))
}

type PreparedRow = (i64, String, String, Option<String>, Option<String>);

struct Prepared {
    pub(in crate::store) key: Key,
    existing: Option<PreparedRow>,
    note: Option<String>,
}

impl Prepared {
    fn changes_document(&self, mem: &Memory) -> bool {
        match &self.existing {
            None => true,
            Some((_, title, body, keep_until, recheck_by)) => {
                title != &mem.title
                    || body != &mem.body
                    || keep_until != &mem.keep_until
                    || recheck_by != &mem.recheck_by
            }
        }
    }
}

fn prepare(conn: &Connection, mem: &Memory, note: Option<&str>) -> Result<Prepared> {
    let key = resolve_key(conn, mem)?;
    let existing: Option<PreparedRow> = conn
        .query_row(
            "SELECT id, title, body, keep_until, recheck_by FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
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
    // `mem.audience` was normalised and validated by `document` (or `add`)
    // once, before the transaction; apply trusts the decided row.
    let id = match prepared.existing {
        Some((id, _, _, _, _)) => {
            if pending {
                version::snapshot(tx, id, &prepared.key, prepared.note.as_deref())?;
            }
            update_row(tx, id, mem, &mem.audience)?;
            id
        }
        None => insert_row(tx, &prepared.key, mem, &mem.audience)?,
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
    Ok(id)
}

fn ensure_pen(conn: &Connection, name: &Pen) -> Result<i64> {
    if let Some(id) = pen::owner(conn, Some(name))? {
        return Ok(id);
    }
    name.ensure_ascii()?;
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind) VALUES (?1, 'self')",
        params![name],
    )?;
    pen::owner(conn, Some(name))?
        .ok_or_else(|| Error::Invalid(format!("could not register pen {name}")))
}

fn update_row(tx: &Connection, id: i64, mem: &Memory, audience: &str) -> Result<()> {
    tx.execute(
        "UPDATE memory
            SET title = ?2, body = ?3, tags = ?4, source = ?5,
                asserted_by = COALESCE(?7, asserted_by),
                origin = COALESCE(?8, origin),
                audience = ?9,
                edited_by = COALESCE(?10, ?7, edited_by),
                updated = COALESCE(NULLIF(?6, ''), datetime('now')),
                keep_until = ?11,
                from_record = ?12,
                recheck_by = ?13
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
            audience,
            mem.edited_by,
            mem.keep_until,
            mem.from_record,
            mem.recheck_by
        ],
    )?;
    Ok(())
}

fn insert_row(tx: &Connection, key: &str, mem: &Memory, audience: &str) -> Result<i64> {
    let owner = match mem.asserted_by.as_ref() {
        Some(name) => ensure_pen(tx, name)?,
        None => pen::commons_id(tx)?.ok_or_else(|| {
            Error::Invalid(format!(
                "no `{}` pen: the store has no commons owner to assign",
                pen::COMMONS
            ))
        })?,
    };
    tx.execute(
        "INSERT INTO memory (key, title, body, tags, source, created, updated, asserted_by, origin, audience,
                            edited_by, owner, keep_until, from_record, recheck_by)
         VALUES (?1, ?2, ?3, ?4, ?5,
                 COALESCE(NULLIF(?6, ''), datetime('now')),
                 COALESCE(NULLIF(?7, ''), datetime('now')),
                 COALESCE(?8, 'anonymous'), ?9, ?10,
                 COALESCE(?11, ?8, 'anonymous'), ?12, ?13, ?14, ?15)",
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
            audience,
            mem.edited_by,
            owner,
            mem.keep_until,
            mem.from_record,
            mem.recheck_by
        ],
    )?;
    Ok(tx.last_insert_rowid())
}
