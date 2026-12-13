use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use super::delete::delete_rows;
use super::write::may_read_audience;
use crate::error::{Error, Result};
use crate::store::{audience, pen, relation, sudo, version};

pub(in crate::store) fn log_pen_event(
    tx: &Connection,
    key: &str,
    action: &str,
    pen: Option<i64>,
    from: Option<i64>,
    to: Option<i64>,
    detail: Option<&str>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO pen_event (key, action, pen_id, from_pen, to_pen, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![key, action, pen, from, to, detail],
    )?;
    Ok(())
}

pub fn adopt(conn: &Connection, key: &str, pen: &str, force: bool) -> Result<()> {
    assign(conn, key, pen, pen, force)
}

pub fn assign(conn: &Connection, key: &str, actor: &str, to: &str, force: bool) -> Result<()> {
    let audience: Option<String> = conn
        .query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    let audience = audience.ok_or_else(|| Error::NotFound(key.to_string()))?;
    if !may_read_audience(conn, actor, &audience)? {
        return Err(Error::Invalid(format!(
            "{key} is private to {audience}; a pen cannot assign a row it cannot read"
        )));
    }
    let to_id = pen::owner(conn, Some(to))?.ok_or_else(|| {
        Error::Invalid(format!(
            "no pen named {to}; the pen registry has no such row"
        ))
    })?;
    let actor_id =
        pen::id(conn, actor)?.ok_or_else(|| Error::Invalid(format!("no pen named {actor}")))?;
    let actor_owns = pen::owner(conn, Some(actor))?
        .ok_or_else(|| Error::Invalid(format!("no pen named {actor}")))?;
    let root = crate::store::sudo::live(conn, actor, "estate")?.is_some();
    if actor_owns != to_id && !root && !pen::is_below(conn, actor_id, to_id)? {
        return Err(Error::Invalid(format!(
            "{actor} may assign only to itself or its own subtree; assigning to {to} needs a live \
             borrow of estate"
        )));
    }
    let from: Option<i64> = conn
        .query_row(
            "SELECT owner FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(owner_id) = from {
        if owner_id == to_id {
            return Ok(());
        }
        if !root && !pen::is_below(conn, actor_id, owner_id)? {
            return Err(Error::Invalid(format!(
                "{actor} may not reassign {key}: only an ancestor of its owner may take an owned row"
            )));
        }
        if !force {
            return Err(Error::Invalid(format!(
                "{key} already has an owner; taking it needs force=true"
            )));
        }
    }
    let n = conn.execute(
        "UPDATE memory SET owner = ?2 WHERE key = ?1",
        params![key, to_id],
    )?;
    if n == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    let action = if actor_owns == to_id {
        "adopt"
    } else {
        "transfer"
    };
    log_pen_event(conn, key, action, Some(actor_id), from, Some(to_id), None)
}

pub fn disclaim(conn: &Connection, key: &str, pen: &str, publish: bool) -> Result<()> {
    let who = pen::id(conn, pen)?.ok_or_else(|| Error::Invalid(format!("no pen named {pen}")))?;
    let owner_id: Option<i64> = conn
        .query_row(
            "SELECT owner FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let allowed = match owner_id {
        Some(id) => who == id || pen::is_below(conn, who, id)?,
        None => true,
    };
    if !allowed {
        return Err(Error::Invalid(format!(
            "{pen} may not disclaim {key}: only its owner or one of that owner's ancestors may"
        )));
    }
    let from = owner_id;
    let was_private = conn
        .query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|a| a != audience::PUBLIC)
        .unwrap_or(false);
    if was_private && !publish {
        return Err(Error::Invalid(format!(
            "{key} is private; releasing it would publish another pen's words — pass publish=true to do that deliberately"
        )));
    }
    if was_private {
        let audience: String = conn.query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )?;
        if !may_read_audience(conn, pen, &audience)? {
            return Err(Error::Invalid(format!(
                "{pen} cannot publish {key}: the row is addressed in a way that does not include \
                 {pen}, so releasing it would publish words it cannot read"
            )));
        }
    }
    let n = conn.execute(
        "UPDATE memory SET owner = NULL, audience = ?2 WHERE key = ?1",
        params![key, audience::PUBLIC],
    )?;
    if n == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    log_pen_event(
        conn,
        key,
        if was_private { "publish" } else { "disclaim" },
        Some(who),
        from,
        None,
        Some(if was_private {
            "published on disclaim: the row was private and is now readable by every pen"
        } else {
            "released"
        }),
    )
}

pub fn transfer(conn: &Connection, key: &str, from: &str, to: &str) -> Result<()> {
    let from_id = pen::owner(conn, Some(from))?
        .ok_or_else(|| Error::Invalid(format!("no pen named {from}")))?;
    let to_id =
        pen::owner(conn, Some(to))?.ok_or_else(|| Error::Invalid(format!("no pen named {to}")))?;
    let n = conn.execute(
        "UPDATE memory SET owner = ?2 WHERE key = ?1",
        params![key, to_id],
    )?;
    if n == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    log_pen_event(
        conn,
        key,
        "transfer",
        Some(from_id),
        Some(from_id),
        Some(to_id),
        None,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    Inherit,
    Disclaim,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    Memorialize,
    Forget,
    Purge,
}

pub type PenEvent = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[derive(Debug, Clone, Serialize)]
pub struct RetirePreview {
    pub pen: String,
    pub parent: Option<String>,
    pub rows: i64,
    pub private_rows: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Whois {
    pub name: String,
    pub kind: String,
    pub parent: Option<String>,
    pub created: String,
    pub ceased: Option<String>,
    pub relation: Option<String>,
    pub owns: i64,
    pub descendants: i64,
}

type PenFacts = (i64, String, String, Option<i64>, String, Option<String>);

pub fn whois(conn: &Connection, viewer: &str, name: &str) -> Result<Whois> {
    let row: Option<PenFacts> = conn
        .query_row(
            "SELECT id, name, kind, parent_id, created, ceased_at FROM pen WHERE lower(name) = lower(?1)",
            params![name],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((id, stored_name, kind, parent_id, created, ceased)) = row else {
        return Err(Error::Invalid(format!("no pen named {name}")));
    };
    let parent = match parent_id {
        Some(pid) => Some(conn.query_row(
            "SELECT name FROM pen WHERE id = ?1",
            params![pid],
            |r| r.get(0),
        )?),
        None => None,
    };
    let owns: i64 = conn.query_row(
        "SELECT count(*) FROM memory WHERE owner = ?1",
        params![id],
        |r| r.get(0),
    )?;
    let descendants: i64 = conn.query_row(
        "WITH RECURSIVE sub(id) AS (
             SELECT id FROM pen WHERE parent_id = ?1
             UNION
             SELECT c.id FROM pen c JOIN sub s ON c.parent_id = s.id
         )
         SELECT count(*) FROM sub",
        params![id],
        |r| r.get(0),
    )?;
    Ok(Whois {
        name: stored_name.clone(),
        kind,
        parent,
        created,
        ceased,
        relation: relation::relation(conn, viewer, &stored_name)?.map(|k| k.gloss()),
        owns,
        descendants,
    })
}

pub fn ensure_name_uniqueness(conn: &Connection) -> Result<()> {
    let collisions: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT group_concat(name, ' / ') FROM pen GROUP BY lower(name) HAVING count(*) > 1",
        )?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    if collisions.is_empty() {
        conn.execute(
            "CREATE UNIQUE INDEX IF NOT EXISTS pen_name_nocase ON pen(lower(name))",
            [],
        )?;
    } else {
        tracing::warn!(
            collisions = %collisions.join("; "),
            "pen names collide regardless of case: new writes are refused, and a human must decide which row answers"
        );
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Minted {
    pub name: String,
    pub kind: String,
    pub parent: String,
    pub secret: String,
}

pub fn mint(conn: &Connection, caller: &str, name: &str, kind: &str) -> Result<Minted> {
    if kind != "self" && kind != "finger" {
        return Err(Error::Invalid(format!(
            "kind must be `self` or `finger`, not `{kind}`"
        )));
    }
    let pen::Row {
        id: caller_id,
        ceased,
        ..
    } = pen::row(conn, caller)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{caller} has been retired: a pen that has ceased cannot create pens"
        )));
    }
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("a pen needs a name".into()));
    }
    if name.eq_ignore_ascii_case(crate::identity::ANONYMOUS) {
        return Err(Error::Invalid(format!(
            "`{name}` is reserved: it means NO currently existing pen, so it can never be one"
        )));
    }
    if let Some(existing) = pen::find(conn, name)? {
        if let Some(at) = existing.ceased {
            return Err(Error::Invalid(format!(
                "`{name}` was a pen retired at {at}, spelled `{}`: a name is spent — reusing it would \
                 make every ledger row mean two things",
                existing.name
            )));
        }
        return Err(Error::Invalid(format!(
            "`{name}` is already a pen, spelled `{}`: names are unique regardless of case, and the \
             spelling is preserved rather than folded",
            existing.name
        )));
    }
    if name.contains(',') || name.chars().any(char::is_whitespace) {
        return Err(Error::Invalid(format!(
            "{name} cannot be a pen name: audiences are `pen:<name>`, and a comma or a space cannot be \
             addressed"
        )));
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES (?1, ?2, ?3)",
        params![name, kind, caller_id],
    )?;
    let secret = crate::store::credential::issue(&tx, name, Some(caller))?;
    tx.commit()?;
    Ok(Minted {
        name: name.to_string(),
        kind: kind.to_string(),
        parent: caller.to_string(),
        secret,
    })
}

pub fn may_act_as(conn: &Connection, proven: &str, claimed: &str) -> Result<()> {
    if proven.eq_ignore_ascii_case(claimed) {
        return Ok(());
    }
    let pen::Row {
        id: proven_id,
        ceased,
        ..
    } = pen::row(conn, proven)?;
    if ceased.is_some() {
        return Err(Error::Invalid(format!("{proven} has been retired")));
    }
    let claimed_id = pen::id(conn, claimed)?.ok_or_else(|| {
        Error::Invalid(format!(
            "{claimed} is not a pen: a write may name itself or a pen it minted"
        ))
    })?;
    let pen::Row {
        ceased: claimed_ceased,
        ..
    } = pen::row(conn, claimed)?;
    if claimed_ceased.is_some() {
        return Err(Error::Invalid(format!(
            "{claimed} has been retired: a ceased pen cannot be credited for new work"
        )));
    }
    if !pen::is_below(conn, proven_id, claimed_id)? {
        return Err(Error::Invalid(format!(
            "{proven} may not write as {claimed}: a pen credits itself or its own subtree, never a \
             peer and never an ancestor"
        )));
    }
    if sudo::live(conn, claimed, proven)?.is_some() {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "{proven} may not write as {claimed} yet: that needs a LIVE lend — open one with `lend` (it \
         expires, and it can be revoked) rather than inheriting by tree shape"
    )))
}

pub fn retire_preview(conn: &Connection, pen: &str) -> Result<RetirePreview> {
    let pen::Row {
        id,
        parent: parent_id,
        ..
    } = pen::row(conn, pen)?;
    let stored: String =
        conn.query_row("SELECT name FROM pen WHERE id = ?1", params![id], |r| {
            r.get(0)
        })?;
    let rows: i64 = conn.query_row(
        "SELECT count(*) FROM memory WHERE owner = ?1",
        params![id],
        |r| r.get(0),
    )?;
    let private_rows: i64 = conn.query_row(
        "SELECT count(*) FROM memory WHERE owner = ?1 AND audience <> ?2",
        params![id, audience::PUBLIC],
        |r| r.get(0),
    )?;
    let parent: Option<String> = match parent_id {
        Some(pid) => conn
            .query_row("SELECT name FROM pen WHERE id = ?1", params![pid], |r| {
                r.get(0)
            })
            .optional()?,
        None => None,
    };
    Ok(RetirePreview {
        pen: stored,
        parent,
        rows,
        private_rows,
    })
}

pub fn retire(
    conn: &Connection,
    pen: &str,
    caller: &str,
    rows: Rows,
    history: History,
) -> Result<RetirePreview> {
    // ONE transaction for the whole retirement: the preview, the authorization, every row's
    // disposal, the history erase and the tombstone commit together or not at all. Disposing of a
    // pen is many statements over many rows; committed one at a time, a failure in the middle leaves
    // a pen half-disposed — some rows moved to the parent, the rest still owned by a pen that is not
    // yet ceased — and nothing in the row to say which is which.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;

    let preview = retire_preview(&tx, pen)?;
    let (id, parent_id) = authorize_retire(&tx, pen, caller)?;
    let parent = matches!(rows, Rows::Inherit).then_some(parent_id);

    for key in rows_owned_by(&tx, id)? {
        dispose_row(&tx, id, &key, rows, parent, history)?;
    }
    drop_authority(&tx, id)?;

    log_pen_event(
        &tx,
        "",
        "retire",
        Some(id),
        Some(id),
        parent,
        Some(&format!(
            "rows: {:?} ({} rows, {} private), history: {:?}",
            rows, preview.rows, preview.private_rows, history
        )),
    )?;
    tx.commit()?;
    Ok(preview)
}

fn authorize_retire(conn: &Connection, pen: &str, caller: &str) -> Result<(i64, i64)> {
    let caller_id =
        pen::id(conn, caller)?.ok_or_else(|| Error::Invalid(format!("no pen named {caller}")))?;
    let pen::Row {
        id,
        parent: parent_id,
        ceased: ceased_at,
        ..
    } = pen::row(conn, pen)?;
    if ceased_at.is_some() {
        return Err(Error::Invalid(format!("{pen} is already retired")));
    }
    let Some(parent_id) = parent_id else {
        return Err(Error::Invalid(format!(
            "{pen} is a root pen and is not retirable: the estate's own standing changes by configuration, not by an API call"
        )));
    };
    if !(caller_id == parent_id || pen::is_below(conn, caller_id, parent_id)?) {
        return Err(Error::Invalid(format!(
            "{caller} may not retire {pen}: only an ancestor may"
        )));
    }
    Ok((id, parent_id))
}

fn rows_owned_by(conn: &Connection, id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT key FROM memory WHERE owner = ?1 ORDER BY key")?;
    Ok(stmt
        .query_map(params![id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One row's disposal, inside the retirement's transaction: `Rows::Delete` needs the caller's
/// transaction because a nested one is a `BEGIN` inside a `BEGIN`.
fn dispose_row(
    tx: &Transaction<'_>,
    id: i64,
    key: &str,
    rows: Rows,
    parent: Option<i64>,
    history: History,
) -> Result<()> {
    match rows {
        Rows::Inherit => inherit_row(tx, id, key, parent.expect("checked above"))?,
        Rows::Disclaim => disclaim_row(tx, id, key)?,
        Rows::Delete => delete_row(tx, id, key)?,
    }
    if !matches!(history, History::Memorialize) {
        version::erase(tx, key)?;
    }
    Ok(())
}

fn inherit_row(conn: &Connection, id: i64, key: &str, to: i64) -> Result<()> {
    conn.execute(
        "UPDATE memory SET owner = ?2 WHERE key = ?1",
        params![key, to],
    )?;
    log_pen_event(
        conn,
        key,
        "transfer",
        Some(id),
        Some(id),
        Some(to),
        Some("inherited on retirement"),
    )
}

fn disclaim_row(conn: &Connection, id: i64, key: &str) -> Result<()> {
    let was_private: bool = conn
        .query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|a| a != audience::PUBLIC)
        .unwrap_or(false);
    conn.execute(
        "UPDATE memory SET owner = NULL, audience = ?2 WHERE key = ?1",
        params![key, audience::PUBLIC],
    )?;
    log_pen_event(
        conn,
        key,
        "disclaim",
        Some(id),
        Some(id),
        None,
        Some(if was_private {
            "disclaimed on retirement: private dropped, a disclaimed row is public"
        } else {
            "disclaimed on retirement"
        }),
    )
}

fn delete_row(tx: &Transaction<'_>, id: i64, key: &str) -> Result<()> {
    log_pen_event(
        tx,
        key,
        "delete",
        Some(id),
        Some(id),
        None,
        Some("deleted on retirement"),
    )?;
    delete_rows(tx, key, None, false).map(|_| ())
}

fn drop_authority(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "WITH RECURSIVE chain(id) AS (
             SELECT id FROM active_sudo WHERE powerful = ?1 OR weak = ?1
             UNION
             SELECT child.id FROM active_sudo child JOIN chain ON child.via = chain.id
         )
         DELETE FROM active_sudo WHERE id IN (SELECT id FROM chain)",
        params![id],
    )?;
    conn.execute(
        "DELETE FROM sudoers WHERE powerful = ?1 OR weak = ?1",
        params![id],
    )?;
    conn.execute(
        "UPDATE pen SET ceased_at = datetime('now') WHERE id = ?1",
        params![id],
    )?;
    conn.execute("DELETE FROM pen_credential WHERE pen_id = ?1", params![id])?;
    Ok(())
}

pub fn pen_events(conn: &Connection, key: &str) -> Result<Vec<PenEvent>> {
    let mut stmt = conn.prepare(
        "SELECT at, action,
                (SELECT name FROM pen WHERE id = from_pen),
                (SELECT name FROM pen WHERE id = to_pen),
                (SELECT name FROM pen WHERE id = pen_id)
           FROM pen_event WHERE key = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
