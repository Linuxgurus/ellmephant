use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::memory::get;
use super::pen_life::{log_pen_event, may_act_as};
use super::{Memory, MergeOutcome, Patch};
use crate::error::{Error, Result};
use crate::index;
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

fn resolve_key(conn: &Connection, mem: &Memory) -> Result<String> {
    if !mem.key.trim().is_empty() {
        return Ok(slug::slugify(&mem.key));
    }
    let base = slug::slugify(&mem.title);
    Ok(slug::unique_slug(&base, &taken_variants(conn, &base)?))
}

pub(in crate::store) fn write_links(
    conn: &Connection,
    id: i64,
    key: &str,
    body: &str,
) -> Result<()> {
    conn.execute("DELETE FROM memory_link WHERE from_id = ?1", params![id])?;
    for (kind, target) in links::extract_links(body) {
        if kind == links::Kind::Memory && target == key {
            continue;
        }
        conn.execute(
            "INSERT OR IGNORE INTO memory_link (from_id, to_key, to_type, rel)
             VALUES (?1, ?2, ?3, 'see')",
            params![id, target, kind.as_str()],
        )?;
    }
    Ok(())
}

pub fn add(conn: &Connection, mem: &Memory) -> Result<(i64, String)> {
    let (id, key, _, _) = add_impl(conn, mem, None, None, None, None)?;
    Ok((id, key))
}

pub const MAX_BODY_CHARS: usize = 16_384;

fn check_body(body: &str) -> Result<()> {
    let len = body.chars().count();
    if len > MAX_BODY_CHARS {
        return Err(Error::TooLarge(format!(
            "body too long: {len} chars (limit {MAX_BODY_CHARS}); a memory is one topic, not a \
             payload — split it across memories and link them"
        )));
    }
    Ok(())
}

fn held_authority(conn: &Connection, caller: &str) -> Result<Vec<i64>> {
    Ok(sudo::reachable(conn, caller)?
        .into_iter()
        .map(|(id, _, _)| id)
        .collect())
}

pub(in crate::store) fn may_read_audience(
    conn: &Connection,
    caller: &str,
    audience: &str,
) -> Result<bool> {
    let reader = crate::store::audience::Reader::pen(caller)
        .in_tree(conn)
        .with_borrowed(conn);
    Ok(reader.sees(audience))
}

fn answers_for(conn: &Connection, key: &str, caller: Option<&str>) -> Result<bool> {
    let Some(caller) = caller else {
        return Ok(false);
    };
    let owner: Option<Option<i64>> = conn
        .query_row(
            "SELECT owner FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(Some(owner_id)) = owner else {
        return Ok(false);
    };
    let Some(caller_exact) = pen::id(conn, caller)? else {
        return Ok(false);
    };
    Ok(caller_exact == owner_id || pen::owner(conn, Some(caller))? == Some(owner_id))
}

pub(in crate::store) fn may_write(
    conn: &Connection,
    key: &str,
    caller: Option<&str>,
) -> Result<()> {
    let row: Option<(Option<i64>, String)> = conn
        .query_row(
            "SELECT owner, audience FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((owner, audience)) = row else {
        return Ok(());
    };
    let Some(caller) = caller else {
        return if owner.is_none() {
            Ok(())
        } else {
            Err(Error::Invalid(format!(
                "{key} has an owner; a write must name the pen doing it"
            )))
        };
    };
    let Some(owner_id) = owner else {
        return if may_read_audience(conn, caller, &audience)? {
            Ok(())
        } else {
            Err(Error::Forbidden(format!(
                "{caller} may not write {key}: its audience does not include you"
            )))
        };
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
    actor: Option<&str>,
    credited: Option<&str>,
) -> Result<(i64, String, bool, Option<i64>)> {
    check_body(&mem.body)?;
    if let Some(stamp) = &mem.keep_until {
        crate::store::clock::canonical(conn, stamp)?;
    }
    let key = resolve_key(conn, mem)?;
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // Once the deadline passes the key is FREE: an expired-but-unswept row is
    // erased before this write, so the new row starts with no history rather than
    // resurrecting the old one through a version snapshot.
    let expired: Option<i64> = tx
        .query_row(
            "SELECT id FROM memory
              WHERE key = ?1 AND keep_until IS NOT NULL AND keep_until <= datetime('now')",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = expired {
        version::erase(&tx, &key)?;
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        index::vec::purge(&tx, id)?;
        encode::forget(&tx, &crate::store::links::Kind::Memory.keyslug(&key))?;
    }
    let prepared = prepare(&tx, mem, note)?;
    let queued = prepared.changes_document(mem);
    may_write(&tx, &prepared.key, actor)?;
    if let Some(current) = check_expected_version(&tx, &prepared.key, expected)? {
        return Ok((0, prepared.key, false, Some(current)));
    }
    guard_credit(&tx, credited, actor)?;
    guard_addressed_author(&tx, &prepared.key, mem)?;
    let id = apply(&tx, mem, &prepared)?;
    tx.commit()?;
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

fn guard_credit(conn: &Connection, credited: Option<&str>, actor: Option<&str>) -> Result<()> {
    match (credited, actor) {
        (Some(credited), Some(proven)) if !credited.eq_ignore_ascii_case(proven) => {
            may_act_as(conn, proven, credited)
        }
        _ => Ok(()),
    }
}

/// A row addressed to others must have an author who can read it. That is the
/// whole rule; this only says which part of it a write is breaking.
fn guard_addressed_author(conn: &Connection, key: &str, mem: &Memory) -> Result<()> {
    let addressed = !mem.audience.trim().is_empty() && mem.audience != audience::PUBLIC;
    if !addressed {
        return Ok(());
    }
    audience::validated(conn, &mem.audience)?;

    let stored_audience: Option<String> = conn
        .query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let stored_author: Option<String> = conn
        .query_row(
            "SELECT asserted_by FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let is_anonymous =
        |a: &str| a.trim().is_empty() || a.eq_ignore_ascii_case(crate::identity::ANONYMOUS);
    let legacy_unattributed = stored_author.as_deref().is_some_and(is_anonymous);

    if mem
        .asserted_by
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .is_none()
    {
        return Err(Error::Invalid(format!(
            "`{}` is addressed to others but names no author. An unattributed row has nobody to read \
             it, and the store's own default (`anonymous`) would make it the exact state the audience \
             rule exists to prevent. Name the pen that writes it, or pass `as: <pen>` with a live lend.",
            key
        )));
    }
    let author = mem
        .asserted_by
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    if author.is_some_and(is_anonymous) && !legacy_unattributed {
        return Err(Error::Invalid(format!(
            "`{}` would be addressed to others only while its author claims to be unattributed \
             (`{}`). An unattributed row has nobody to read it: name the pen that writes it, or pass \
             `as: <pen>` with a live lend so the row is theirs.",
            key,
            mem.asserted_by.as_deref().unwrap_or("")
        )));
    }
    let Some(author) = author else {
        return Ok(());
    };
    let legacy_author = is_anonymous(author) && legacy_unattributed;
    if legacy_author || may_read_audience(conn, author, &mem.audience)? {
        return Ok(());
    }

    let was_trapped = stored_audience
        .as_deref()
        .map(|a| !a.trim().is_empty() && a != audience::PUBLIC)
        .unwrap_or(false);
    let audience_changed = !same_audience(stored_audience.as_deref(), &mem.audience);
    Err(Error::Invalid(format!(
        "`{}` {} invisible to its own author: the audience is `{}` and does not include \
         `{author}`. {}\n\nAdd `pen:{author}` — or `subtree:<one of {author}'s ancestors>` if \
         it is for a branch — or make it `public`. If this is genuinely a note FOR someone else \
         and not for you, credit them (`as: <pen>`, which needs a live lend) so the row is \
         theirs and the rule has an author who can read it. A row may be addressed to others; \
         it may not be addressed to others ONLY, because then nobody who answers for it can \
         read it.",
        key,
        if was_trapped {
            "IS ALREADY"
        } else {
            "would be"
        },
        mem.audience,
        if was_trapped && audience_changed {
            "The row was already unreadable to the pen that wrote it; this write changes the \
             audience, but the new one excludes the author too."
        } else if was_trapped {
            "This write did not create that state — the row was already unreadable to the pen \
             that wrote it, and this write does not change the audience."
        } else {
            ""
        }
    )))
}

fn same_audience(stored: Option<&str>, next: &str) -> bool {
    if stored == Some(next) {
        return true;
    }
    match (
        audience::parse(stored.unwrap_or_default()),
        audience::parse(next),
    ) {
        (Some(old), Some(new)) => {
            let mut a: Vec<String> = new.iter().map(|t| t.token()).collect();
            let mut b: Vec<String> = old.iter().map(|t| t.token()).collect();
            a.sort();
            b.sort();
            a == b
        }
        _ => false,
    }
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
    writer: Option<&str>,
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
    if let Some(writer) = writer.filter(|w| !claim.owner.eq_ignore_ascii_case(w)) {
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
    writer: Option<&str>,
) -> Result<()> {
    let Some(mem) = get(conn, key)? else {
        return Ok(());
    };
    if !is_protected(&mem.tags) {
        return Ok(());
    }
    match crate::store::claim::get(conn, key)? {
        Some(claim) if claim.live => match writer {
            Some(w) if claim.owner.eq_ignore_ascii_case(w) => Ok(()),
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

pub(in crate::store) fn guard_audience(
    conn: &Connection,
    existing: Option<&Memory>,
    patch: &Patch,
    writer: Option<&str>,
) -> Result<()> {
    let Some(old) = existing else {
        return Ok(());
    };
    if old.audience == audience::PUBLIC {
        return Ok(());
    }
    if patch.private.is_none() && patch.audience.is_none() {
        return Ok(());
    }
    if answers_for(conn, &old.key, writer)? {
        return Ok(());
    }
    let writer = writer.unwrap_or_default();
    let addressed_exactly = audience::parse(&old.audience)
        .is_some_and(|targets| targets.iter().any(|t| t.token() == audience::pen(writer)));
    if addressed_exactly {
        return Ok(());
    }
    let unchanged = patch
        .audience
        .as_deref()
        .and_then(audience::parse)
        .is_some_and(|t| {
            let mut a: Vec<String> = t.iter().map(|x| x.token()).collect();
            let mut b: Vec<String> = audience::parse(&old.audience)
                .unwrap_or_default()
                .iter()
                .map(|x| x.token())
                .collect();
            a.sort();
            b.sort();
            a == b
        });
    if unchanged {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "`{}` is private to another pen: its audience is not yours to change. A row you cannot read \
         is not a row you may publish.",
        old.key
    )))
}

pub fn merge(conn: &Connection, patch: &Patch) -> Result<MergeOutcome> {
    let probe = Memory {
        key: patch.key.clone().unwrap_or_default(),
        title: patch.title.clone().unwrap_or_default(),
        ..Default::default()
    };
    let key = resolve_key(conn, &probe)?;
    let now = crate::store::clock::now(conn)?;
    // A row past its deadline is already gone to every reader; a write behaves as
    // if the key were free, so `add_impl` starts a new row with no history.
    let existing =
        get(conn, &key)?.filter(|m| crate::store::clock::live(m.keep_until.as_deref(), &now));
    let was_tags = existing
        .as_ref()
        .map(|m| m.tags.clone())
        .unwrap_or_default();
    let writer = patch.acted_by.as_deref();
    let ctx = rules::WriteCtx {
        conn,
        patch,
        key: &key,
        existing: existing.as_ref(),
        was_tags: &was_tags,
        writer,
    };
    rules::run(rules::RULES_PRE, &ctx)?;
    if existing.is_some() {
        may_write(conn, &key, writer)?;
    }
    rules::run(rules::RULES_POST, &ctx)?;

    let (mem, created) = document(&ctx)?;

    let (_id, key, queued, conflict) = add_impl(
        conn,
        &mem,
        patch.version_note.as_deref(),
        patch.expected_version,
        patch.acted_by.as_deref(),
        patch.asserted_by.as_deref(),
    )?;
    let style = if conflict.is_none() && !crate::store::style::is_identity(&key) {
        crate::store::style::style_hint(&mem.body)
    } else {
        None
    };
    Ok(MergeOutcome {
        key,
        created: created && conflict.is_none(),
        queued,
        conflict,
        style,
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
        Some(spec) => audience::validated(ctx.conn, spec)?,
        None => match (patch.private, old) {
            (None, Some(o)) => o.audience.clone(),
            (private, _) => audience::for_write(
                private == Some(true),
                patch
                    .acted_by
                    .as_deref()
                    .or(patch.asserted_by.as_deref())
                    .or(old.and_then(|o| o.asserted_by.as_deref())),
            )?,
        },
    };
    let keep_until = match &patch.keep_until {
        Some(stamp) if stamp.trim().is_empty() => None,
        Some(stamp) => Some(crate::store::clock::canonical(ctx.conn, stamp)?),
        None => old.and_then(|o| o.keep_until.clone()),
    };
    Ok((
        Memory {
            key: ctx.key.to_string(),
            title,
            body,
            tags,
            source,
            asserted_by,
            edited_by,
            origin,
            audience,
            keep_until,
            ..Default::default()
        },
        old.is_none(),
    ))
}

pub(in crate::store) struct Prepared {
    pub(in crate::store) key: String,
    existing: Option<(i64, String, String, Option<String>)>,
    note: Option<String>,
}

impl Prepared {
    pub(in crate::store) fn changes_document(&self, mem: &Memory) -> bool {
        match &self.existing {
            None => true,
            Some((_, title, body, keep_until)) => {
                title != &mem.title || body != &mem.body || keep_until != &mem.keep_until
            }
        }
    }
}

pub(in crate::store) fn prepare(
    conn: &Connection,
    mem: &Memory,
    note: Option<&str>,
) -> Result<Prepared> {
    let key = resolve_key(conn, mem)?;
    let existing: Option<(i64, String, String, Option<String>)> = conn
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

pub(in crate::store) fn apply(tx: &Connection, mem: &Memory, prepared: &Prepared) -> Result<i64> {
    let pending = prepared.changes_document(mem);
    let checked_audience = audience::validated(tx, audience::effective(&mem.audience))?;
    let id = match prepared.existing {
        Some((id, _, _, _)) => {
            if pending {
                version::snapshot(tx, id, &prepared.key, prepared.note.as_deref())?;
            }
            update_row(tx, id, mem, &checked_audience)?;
            id
        }
        None => insert_row(tx, &prepared.key, mem, &checked_audience)?,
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

fn ensure_pen(conn: &Connection, name: &str) -> Result<i64> {
    if let Some(id) = pen::owner(conn, Some(name))? {
        return Ok(id);
    }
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
                keep_until = ?11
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
            mem.keep_until
        ],
    )?;
    Ok(())
}

fn insert_row(tx: &Connection, key: &str, mem: &Memory, audience: &str) -> Result<i64> {
    tx.execute(
        "INSERT INTO memory (key, title, body, tags, source, created, updated, asserted_by, origin, audience,
                            edited_by, owner, keep_until)
         VALUES (?1, ?2, ?3, ?4, ?5,
                 COALESCE(NULLIF(?6, ''), datetime('now')),
                 COALESCE(NULLIF(?7, ''), datetime('now')),
                 COALESCE(?8, 'anonymous'), ?9, ?10,
                 COALESCE(?11, ?8, 'anonymous'), ?12, ?13)",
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
            match mem.asserted_by.as_deref() {
                Some(name) => Some(ensure_pen(tx, name)?),
                None => None,
            },
            mem.keep_until
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

pub fn delete(conn: &Connection, key: &str, acted_by: Option<&str>) -> Result<bool> {
    guard_protected_lease(conn, key, acted_by)?;
    delete_impl(conn, key, acted_by, true)
}

pub(in crate::store) fn delete_impl(
    conn: &Connection,
    key: &str,
    acted_by: Option<&str>,
    log: bool,
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let existed = delete_rows(&tx, key, acted_by, log)?;
    tx.commit()?;
    Ok(existed)
}

/// The body of `delete_impl` with the caller's transaction already open. Retirement disposes of
/// every row it owns under ONE commit, and SQLite refuses a `BEGIN` inside a `BEGIN`, so the two
/// callers differ only in who owns the transaction.
pub(in crate::store) fn delete_rows(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    acted_by: Option<&str>,
    log: bool,
) -> Result<bool> {
    if log {
        may_write(tx, key, acted_by)?;
    }
    encode::forget(tx, &crate::store::links::Kind::Memory.keyslug(key))?;
    let row: Option<(i64, String, Option<i64>, Option<String>)> = tx
        .query_row(
            "SELECT id, audience, owner, keep_until FROM memory WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let existed = row.is_some();
    if let Some((id, audience, owner, keep_until)) = row {
        let now = crate::store::clock::now(tx)?;
        let live = crate::store::clock::live(keep_until.as_deref(), &now);
        if live {
            version::snapshot(tx, id, key, None)?;
        } else {
            // The row was already gone to readers and owed no history: deleting it
            // must not manufacture the version the deadline promised not to keep.
            version::erase(tx, key)?;
        }
        tx.execute("DELETE FROM memory WHERE id = ?1", params![id])?;
        if log {
            let actor = match acted_by {
                Some(name) => pen::id(tx, name)?,
                None => None,
            };
            log_pen_event(tx, key, "delete", actor, owner, None, None)?;
        }
        if !live {
            index::vec::purge(tx, id)?;
        } else if audience == audience::PUBLIC || audience.is_empty() {
            index::vec::delete(tx, id)?;
        } else {
            index::vec::purge(tx, id)?;
        }
    }
    Ok(existed)
}
