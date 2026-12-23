use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use super::delete::delete_rows;
use super::write::may_read_audience;
use crate::error::{Error, Result};
use crate::names::{Audience, Key, Pen};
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

fn row_owner(conn: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT owner FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

fn row_audience(conn: &Connection, key: &str) -> Result<Option<Audience>> {
    Ok(conn
        .query_row(
            "SELECT audience FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?)
}

fn is_private_audience(audience: &Audience) -> bool {
    !audience.is_public()
}

/// The one place a row's owner is written and the change is entered in the pen ledger.
fn move_owner(
    conn: &Connection,
    key: &str,
    to: i64,
    action: &str,
    pen_id: i64,
    from: Option<i64>,
    detail: Option<&str>,
) -> Result<()> {
    let n = conn.execute(
        "UPDATE memory SET owner = ?2 WHERE key = ?1",
        params![key, to],
    )?;
    if n == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    log_pen_event(conn, key, action, Some(pen_id), from, Some(to), detail)
}

fn release_row(
    conn: &Connection,
    key: &str,
    action: &str,
    pen_id: i64,
    from: Option<i64>,
    detail: &str,
) -> Result<()> {
    let commons = pen::commons_id(conn)?.ok_or_else(|| {
        Error::Invalid(format!(
            "no `{}` pen: the store has no commons owner",
            pen::COMMONS
        ))
    })?;
    let n = conn.execute(
        "UPDATE memory SET owner = ?2, audience = ?3 WHERE key = ?1",
        params![key, commons, audience::PUBLIC],
    )?;
    if n == 0 {
        return Err(Error::NotFound(key.to_string()));
    }
    log_pen_event(
        conn,
        key,
        action,
        Some(pen_id),
        from,
        Some(commons),
        Some(detail),
    )
}

pub fn adopt(conn: &Connection, key: &Key, pen: &Pen, force: bool) -> Result<()> {
    assign(conn, key, pen, pen, force)
}

pub fn assign(conn: &Connection, key: &Key, actor: &Pen, to: &Pen, force: bool) -> Result<()> {
    let audience = row_audience(conn, key)?.ok_or_else(|| Error::NotFound(key.to_string()))?;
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
    let root = crate::store::sudo::live(conn, actor, &Pen::new("estate")?)?.is_some();
    let tree = pen::PenTree::new(conn);
    if actor_owns != to_id && !root && !tree.is_below(actor_id, to_id)? {
        return Err(Error::Invalid(format!(
            "{actor} may assign only to itself or its own subtree; assigning to {to} needs a live \
             borrow of estate"
        )));
    }
    let from = row_owner(conn, key)?;
    let commons = pen::commons_id(conn)?;
    let owned = from.filter(|id| Some(*id) != commons);
    if let Some(owner_id) = owned {
        if owner_id == to_id {
            return Ok(());
        }
        if !root && !tree.is_below(actor_id, owner_id)? {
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
    let action = if actor_owns == to_id {
        "adopt"
    } else {
        "transfer"
    };
    move_owner(conn, key, to_id, action, actor_id, from, None)
}

pub fn disclaim(conn: &Connection, key: &Key, pen: &Pen, publish: bool) -> Result<()> {
    let who = pen::id(conn, pen)?.ok_or_else(|| Error::Invalid(format!("no pen named {pen}")))?;
    let owner_id = row_owner(conn, key)?;
    let tree = pen::PenTree::new(conn);
    let commons = pen::commons_id(conn)?;
    let allowed = match owner_id {
        Some(id) if Some(id) == commons => true,
        Some(id) => who == id || tree.is_below(who, id)?,
        None => true,
    };
    if !allowed {
        return Err(Error::Invalid(format!(
            "{pen} may not disclaim {key}: only its owner or one of that owner's ancestors may"
        )));
    }
    let from = owner_id;
    let current_audience = row_audience(conn, key)?;
    let was_private = current_audience.as_ref().is_some_and(is_private_audience);
    if was_private && !publish {
        return Err(Error::Invalid(format!(
            "{key} is private; releasing it would publish another pen's words — pass publish=true to do that deliberately"
        )));
    }
    if was_private {
        let audience = current_audience.as_ref().cloned().unwrap_or_default();
        if !may_read_audience(conn, pen, &audience)? {
            return Err(Error::Invalid(format!(
                "{pen} cannot publish {key}: the row is addressed in a way that does not include \
                 {pen}, so releasing it would publish words it cannot read"
            )));
        }
    }
    release_row(
        conn,
        key,
        if was_private { "publish" } else { "disclaim" },
        who,
        from,
        if was_private {
            "published on disclaim: the row was private and is now readable by every pen"
        } else {
            "released"
        },
    )
}

pub fn transfer(conn: &Connection, key: &Key, from: &Pen, to: &Pen) -> Result<()> {
    let from_id = pen::owner(conn, Some(from))?
        .ok_or_else(|| Error::Invalid(format!("no pen named {from}")))?;
    let to_id =
        pen::owner(conn, Some(to))?.ok_or_else(|| Error::Invalid(format!("no pen named {to}")))?;
    move_owner(conn, key, to_id, "transfer", from_id, Some(from_id), None)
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
    pub pen: Pen,
    pub parent: Option<Pen>,
    pub rows: i64,
    pub private_rows: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Whois {
    pub name: Pen,
    pub kind: String,
    pub parent: Option<Pen>,
    pub created: String,
    pub ceased: Option<String>,
    pub frozen_at: Option<String>,
    pub frozen_by: Option<Pen>,
    pub identities: Vec<super::pen_authority::ExternalId>,
    pub relation: Option<String>,
    pub owns: i64,
    pub descendants: i64,
}

type PenFacts = (i64, String, String, Option<i64>, String, Option<String>);

fn parent_name(conn: &Connection, parent_id: Option<i64>) -> Result<Option<Pen>> {
    let Some(pid) = parent_id else {
        return Ok(None);
    };
    let name: String = conn.query_row("SELECT name FROM pen WHERE id = ?1", params![pid], |r| {
        r.get(0)
    })?;
    Ok(Some(Pen::new(&name)?))
}

pub fn whois(conn: &Connection, viewer: &Pen, name: &Pen) -> Result<Whois> {
    let row: Option<(PenFacts, Option<String>, Option<i64>)> = conn
        .query_row(
            "SELECT id, name, kind, parent_id, created, ceased_at, frozen_at, frozen_by FROM pen
              WHERE lower(name) = lower(?1)
              ORDER BY CASE WHEN name = ?1 THEN 0 ELSE 1 END, id
              LIMIT 1",
            params![name],
            |r| {
                Ok((
                    (
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ),
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()?;
    let Some(((id, stored_name, kind, parent_id, created, ceased), frozen_at, frozen_by)) = row
    else {
        return Err(Error::Invalid(format!("no pen named {name}")));
    };
    let stored_name = Pen::new(&stored_name)?;
    let tree = pen::PenTree::new(conn);
    let parent = parent_name(conn, parent_id)?;
    let owns: i64 = conn.query_row(
        "SELECT count(*) FROM memory WHERE owner = ?1",
        params![id],
        |r| r.get(0),
    )?;
    let descendants = tree
        .descendants(&pen::Row {
            id,
            name: stored_name.clone(),
            kind: kind.clone(),
            parent: parent_id,
            ceased: ceased.clone(),
        })?
        .len() as i64;
    let frozen_by = match frozen_by {
        Some(id) => parent_name(conn, Some(id))?,
        None => None,
    };
    let identities = super::pen_authority::external_ids(conn, id)?;
    Ok(Whois {
        name: stored_name.clone(),
        kind,
        parent,
        created,
        ceased,
        frozen_at,
        frozen_by,
        identities,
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
    pub name: Pen,
    pub kind: String,
    pub parent: Pen,
    pub secret: String,
}

pub fn mint(conn: &Connection, caller: &Pen, name: &Pen, kind: &str) -> Result<Minted> {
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
    super::pen_authority::ensure_writable(conn, caller)?;
    name.ensure_ascii()?;
    if name.is(crate::identity::ANONYMOUS) {
        return Err(Error::Invalid(format!(
            "`{name}` is reserved: it means NO currently existing pen, so it can never be one"
        )));
    }
    if name.is(pen::COMMONS) {
        return Err(Error::Invalid(format!(
            "`{name}` is reserved: it owns deliberate commons rows and can never be a pen"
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
    if name.chars().any(char::is_whitespace) {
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
        name: Pen::new(name.as_str())?,
        kind: kind.to_string(),
        parent: caller.clone(),
        secret,
    })
}

pub fn may_act_as(conn: &Connection, proven: &Pen, claimed: &Pen) -> Result<()> {
    super::pen_authority::ensure_writable(conn, proven)?;
    if proven.is(claimed.as_str()) {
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
    if super::pen_authority::is_frozen(conn, claimed)? {
        return Err(Error::Invalid(format!(
            "{claimed} is frozen: it cannot be credited for new work while frozen"
        )));
    }
    if !pen::PenTree::new(conn).is_below(proven_id, claimed_id)? {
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

pub fn retire_preview(conn: &Connection, pen: &Pen) -> Result<RetirePreview> {
    let pen::Row {
        id,
        name: stored,
        parent: parent_id,
        ..
    } = pen::row(conn, pen)?;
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

    Ok(RetirePreview {
        pen: Pen::new(&stored)?,
        parent: parent_name(conn, parent_id)?,
        rows,
        private_rows,
    })
}

/// How retirement disposes of the rows a pen owns and what it keeps of their history.
#[derive(Debug, Clone, Copy)]
struct RetireRowPolicy {
    rows: Rows,
    history: History,
    parent: Option<i64>,
}

impl RetireRowPolicy {
    fn new(rows: Rows, history: History, parent_id: i64) -> Self {
        Self {
            rows,
            history,
            parent: matches!(rows, Rows::Inherit).then_some(parent_id),
        }
    }

    /// Dispose of one row inside the retirement's transaction: `Rows::Delete` needs the caller's
    /// transaction because a nested one is a `BEGIN` inside a `BEGIN`.
    fn dispose(&self, tx: &Transaction<'_>, pen_id: i64, key: &Key) -> Result<()> {
        match self.rows {
            Rows::Inherit => {
                let to = self.parent.expect("inherit policy carries its parent");
                move_owner(
                    tx,
                    key,
                    to,
                    "transfer",
                    pen_id,
                    Some(pen_id),
                    Some("inherited on retirement"),
                )?;
            }
            Rows::Disclaim => disclaim_on_retirement(tx, pen_id, key)?,
            Rows::Delete => delete_on_retirement(tx, pen_id, key)?,
        }
        self.dispose_history(tx, key)
    }

    fn dispose_history(&self, tx: &Transaction<'_>, key: &Key) -> Result<()> {
        match self.history {
            History::Memorialize => Ok(()),
            History::Forget | History::Purge => {
                version::erase(tx, key)?;
                Ok(())
            }
        }
    }

    fn ledger_detail(&self, preview: &RetirePreview) -> String {
        format!(
            "rows: {:?} ({} rows, {} private), history: {:?}",
            self.rows, preview.rows, preview.private_rows, self.history
        )
    }
}

struct RetireTarget {
    id: i64,
    parent_id: i64,
}

pub fn retire(
    conn: &Connection,
    pen: &Pen,
    caller: &Pen,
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
    let target = authorize_retire(&tx, pen, caller)?;
    let policy = RetireRowPolicy::new(rows, history, target.parent_id);

    for key in rows_owned_by(&tx, target.id)? {
        policy.dispose(&tx, target.id, &key)?;
    }
    drop_authority(&tx, target.id)?;

    log_pen_event(
        &tx,
        "",
        "retire",
        Some(target.id),
        Some(target.id),
        policy.parent,
        Some(&policy.ledger_detail(&preview)),
    )?;
    tx.commit()?;
    Ok(preview)
}

fn authorize_retire(conn: &Connection, pen: &Pen, caller: &Pen) -> Result<RetireTarget> {
    let caller_id =
        pen::id(conn, caller)?.ok_or_else(|| Error::Invalid(format!("no pen named {caller}")))?;
    let pen::Row {
        id,
        name: stored,
        parent: parent_id,
        ceased: ceased_at,
        ..
    } = pen::row(conn, pen)?;
    if stored.is(pen::COMMONS) {
        return Err(Error::Invalid(format!(
            "`{stored}` is the commons sentinel and is not retirable"
        )));
    }
    if ceased_at.is_some() {
        return Err(Error::Invalid(format!("{pen} is already retired")));
    }
    let Some(parent_id) = parent_id else {
        return Err(Error::Invalid(format!(
            "{pen} is a root pen and is not retirable: the estate's own standing changes by configuration, not by an API call"
        )));
    };
    if !(caller_id == parent_id || pen::PenTree::new(conn).is_below(caller_id, parent_id)?) {
        return Err(Error::Invalid(format!(
            "{caller} may not retire {pen}: only an ancestor may"
        )));
    }
    Ok(RetireTarget { id, parent_id })
}

fn rows_owned_by(conn: &Connection, id: i64) -> Result<Vec<Key>> {
    let mut stmt = conn.prepare("SELECT key FROM memory WHERE owner = ?1 ORDER BY key")?;
    Ok(stmt
        .query_map(params![id], |r| r.get::<_, Key>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn disclaim_on_retirement(conn: &Connection, id: i64, key: &Key) -> Result<()> {
    let was_private = row_audience(conn, key)?
        .as_ref()
        .is_some_and(is_private_audience);
    release_row(
        conn,
        key,
        "disclaim",
        id,
        Some(id),
        if was_private {
            "disclaimed on retirement: private dropped, a disclaimed row is public"
        } else {
            "disclaimed on retirement"
        },
    )
}

fn delete_on_retirement(tx: &Transaction<'_>, id: i64, key: &Key) -> Result<()> {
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
