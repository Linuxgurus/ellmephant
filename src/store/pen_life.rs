use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::names::Pen;
use crate::store::{pen, relation};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Whois {
    pub name: Pen,
    pub kind: String,
    pub parent: Option<Pen>,
    pub created: String,
    pub ceased: Option<String>,
    pub frozen_at: Option<String>,
    pub frozen_by: Option<Pen>,
    pub relation: Option<String>,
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
    Ok(Whois {
        name: stored_name.clone(),
        kind,
        parent,
        created,
        ceased,
        frozen_at,
        frozen_by,
        relation: relation::relation(conn, viewer, &stored_name)?.map(|k| k.gloss()),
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
            "{name} cannot be a pen name: whitespace cannot be addressed"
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
    Ok(())
}
