use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::names::{Audience, Pen};
use crate::store::audience::{self, Reader};
use crate::store::pen;

pub const MAX_KEY_LEN: usize = 128;

pub const MAX_VALUE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub key: String,
    pub value: String,
    pub set_audience: Audience,
    pub read_audience: Audience,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Pen>,
    pub updated_at: String,
    pub source: String,
}

const COLUMNS: &str =
    "c.key, c.value, c.set_audience, c.read_audience, p.name, c.updated_at, c.source";

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        key: r.get(0)?,
        value: r.get(1)?,
        set_audience: r.get(2)?,
        read_audience: r.get(3)?,
        owner: r.get(4)?,
        updated_at: r.get(5)?,
        source: r.get(6)?,
    })
}

pub fn normalize_key(raw: &str) -> Result<String> {
    let key = raw.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Err(Error::Invalid(
            "a config item needs a non-empty `key`".into(),
        ));
    }
    if key.len() > MAX_KEY_LEN {
        return Err(Error::Invalid(format!(
            "config key is {} bytes; the limit is {MAX_KEY_LEN}",
            key.len()
        )));
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::Invalid(format!(
            "`{raw}` is not a config key: no whitespace or control characters"
        )));
    }
    Ok(key)
}

pub fn normalize_value(raw: &str) -> Result<String> {
    if raw.trim().is_empty() {
        return Err(Error::Invalid(
            "a config value may not be empty; omit the item instead of storing a blank".into(),
        ));
    }
    if raw.len() > MAX_VALUE_BYTES {
        return Err(Error::TooLarge(format!(
            "config value is {} bytes; the limit is {MAX_VALUE_BYTES}",
            raw.len()
        )));
    }
    Ok(raw.to_string())
}

fn load(conn: &Connection, key: &str) -> Result<Option<Item>> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM config c LEFT JOIN pen p ON p.id = c.owner WHERE c.key = ?1"
        ),
        params![key],
        row_to_item,
    )
    .optional()
    .map_err(Error::from)
}

fn stored_authority(conn: &Connection, key: &str) -> Result<(Option<i64>, Option<i64>)> {
    conn.query_row(
        "SELECT granted_by, owner FROM config WHERE key = ?1",
        params![key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("config `{key}` is absent")))
}

pub fn get(conn: &Connection, reader: &Reader, key: &str) -> Result<Option<Item>> {
    let key = normalize_key(key)?;
    Ok(load(conn, &key)?.filter(|item| reader.sees(&item.read_audience)))
}

pub fn list(conn: &Connection, reader: &Reader, prefix: Option<&str>) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM config c LEFT JOIN pen p ON p.id = c.owner ORDER BY c.key"
    ))?;
    let rows = stmt.query_map([], row_to_item)?;
    let prefix = prefix.map(|p| p.trim().to_ascii_lowercase());
    let mut out = Vec::new();
    for row in rows {
        let item = row?;
        if prefix
            .as_deref()
            .is_some_and(|p| !p.is_empty() && !item.key.starts_with(p))
        {
            continue;
        }
        if reader.sees(&item.read_audience) {
            out.push(item);
        }
    }
    Ok(out)
}

/// The one write gate for config rows: `set`, `unset` and `define` all pass through it.
///
/// A row may be changed, retired or redefined only by a reader its current `set_audience`
/// admits; a reader may grant an audience only for pens it can address (itself, its subtree, or
/// under the root's break-glass).
struct ConfigGuard<'a> {
    reader: &'a Reader,
}

#[derive(Debug, Clone, Copy)]
enum WriteVerb {
    Set,
    Unset,
    Redefine,
}

impl<'a> ConfigGuard<'a> {
    fn new(reader: &'a Reader) -> Self {
        Self { reader }
    }

    fn authorize(&self, old: &Item, verb: WriteVerb, who: Option<&Pen>) -> Result<()> {
        if self.reader.sees(&old.set_audience) {
            return Ok(());
        }
        let who = who.map(Pen::as_str).unwrap_or_default();
        let message = match verb {
            WriteVerb::Set => format!(
                "{} may not set `{}`: its `set_audience` is `{}`",
                who, old.key, old.set_audience
            ),
            WriteVerb::Unset => format!(
                "{} may not unset `{}`: its `set_audience` is `{}`",
                who, old.key, old.set_audience
            ),
            WriteVerb::Redefine => format!(
                "may not redefine `{}`: its current `set_audience` is `{}`",
                old.key, old.set_audience
            ),
        };
        Err(Error::Forbidden(message))
    }

    fn has_acl_authority(&self, conn: &Connection, old: &Item) -> Result<bool> {
        if self.reader.is_root() {
            return Ok(true);
        }
        let Some(me) = self.reader.pen_name() else {
            return Ok(false);
        };
        let me = Pen::new(me)?;
        let Some(me_id) = pen::id(conn, &me)? else {
            return Ok(false);
        };
        let (granted_by, owner) = stored_authority(conn, &old.key)?;
        let target_id = match granted_by {
            Some(id) => id,
            None => {
                if !self.reader.sees(&old.set_audience) {
                    return Ok(false);
                }
                let Some(owner_id) = owner else {
                    return Ok(false);
                };
                owner_id
            }
        };
        if me_id == target_id {
            return Ok(true);
        }
        pen::is_below(conn, me_id, target_id)
    }

    fn authorize_acl_change(&self, conn: &Connection, old: &Item, who: Option<&Pen>) -> Result<()> {
        if self.has_acl_authority(conn, old)? {
            return Ok(());
        }
        if !self.reader.sees(&old.set_audience) {
            return self.authorize(old, WriteVerb::Redefine, who);
        }
        let who = who.map(Pen::as_str).unwrap_or_default();
        Err(Error::Forbidden(format!(
            "{} may not change `set_audience` for `{}`: only its grantor, an ancestor of that \
             grantor, or root may rewrite the ACL",
            who, old.key
        )))
    }

    fn may_address(&self, conn: &Connection, name: &Pen) -> Result<bool> {
        if self.reader.is_root() {
            return Ok(true);
        }
        let Some(me) = self.reader.pen_name() else {
            return Ok(false);
        };
        if me.eq_ignore_ascii_case(name.as_str()) {
            return Ok(true);
        }
        let me = Pen::new(me)?;
        let Some(me_id) = pen::id(conn, &me)? else {
            return Ok(false);
        };
        let Some(target_id) = pen::id(conn, name)? else {
            return Ok(false);
        };
        pen::is_below(conn, me_id, target_id)
    }
}

/// The arguments to [`define`]: either create an item or replace one, writing its ACL and reason.
#[derive(Debug, Clone, Copy)]
pub struct ConfigSpec<'a> {
    pub who: Option<&'a Pen>,
    pub key: &'a str,
    pub value: &'a str,
    pub set_audience: &'a Audience,
    pub read_audience: &'a Audience,
    pub source: &'a str,
}

pub fn set(
    conn: &Connection,
    reader: &Reader,
    who: &Pen,
    key: &str,
    value: &str,
    source: Option<&str>,
) -> Result<Item> {
    let key = normalize_key(key)?;
    let value = normalize_value(value)?;
    let Some(old) = load(conn, &key)? else {
        return Err(Error::NotFound(format!(
            "no config `{key}` — define it first (`config_define`), because a value with no written ACL \
             would be whoever happens to write it first"
        )));
    };
    ConfigGuard::new(reader).authorize(&old, WriteVerb::Set, Some(who))?;
    let owner = pen::id(conn, who)?;
    conn.execute(
        "UPDATE config
            SET value = ?2,
                owner = ?3,
                updated_at = datetime('now'),
                source = CASE WHEN ?4 IS NULL OR trim(?4) = '' THEN source ELSE ?4 END
          WHERE key = ?1",
        params![key, value, owner, source],
    )?;
    load(conn, &key)?
        .ok_or_else(|| Error::NotFound(format!("config `{key}` vanished while writing it")))
}

/// Remove an item, gated by its current `set_audience` — the same boundary `set` uses.
///
/// Returns the item as it stood, or `None` when there was no such item (an unset of something
/// absent is already the requested state, not an error). The row's value and `source` are gone
/// afterwards: `config` keeps no versions, which is why this is a separate, deliberate act.
///
/// The removal writes one `config_event` row first: the actor, the old `set_audience`,
/// `read_audience`, owner and `updated_at`, and a SHA-256 of the value — never the value.
/// **An unset releases the key's NAME**: nothing reserves it, so the next `config_define` of
/// that key creates a fresh row and owns it, whoever it is.
pub fn unset(conn: &Connection, reader: &Reader, who: &Pen, key: &str) -> Result<Option<Item>> {
    let key = normalize_key(key)?;
    let tx = conn.unchecked_transaction()?;
    let Some(old) = load(&tx, &key)? else {
        return Ok(None);
    };
    ConfigGuard::new(reader).authorize(&old, WriteVerb::Unset, Some(who))?;
    // One statement, predicated on the audited ACL. The load above decided the gate; this makes
    // the write conditional on the SAME value it decided on, so a writer that narrowed
    // `set_audience` between the two cannot ride a stale authorisation. 0 rows is a REFUSAL,
    // not a quiet "absent": the only `absent` answer is the load miss above.
    let removed = tx.execute(
        "DELETE FROM config WHERE key = ?1 AND set_audience = ?2",
        params![key, old.set_audience],
    )?;
    if removed == 0 {
        return Err(Error::Forbidden(format!(
            "may not unset `{key}`: the row's `set_audience` changed under the gate that \
             authorised this call — re-read it and try again"
        )));
    }
    // Durable record: config keeps no versions, so this is the only trace of what was removed.
    // It holds the OLD ACL/owner and a hash of the value — never the value itself.
    let mut hasher = Sha256::new();
    hasher.update(old.value.as_bytes());
    let value_sha256 = format!("{:x}", hasher.finalize());
    let actor = pen::id(&tx, who)?;
    // `Item.owner` is the owner NAME; the audit row keeps the referential id so the
    // record joins back to `pen` instead of holding a name a rename would outlive.
    let old_owner_id = match &old.owner {
        Some(name) => pen::id(&tx, name)?,
        None => None,
    };
    tx.execute(
        "INSERT INTO config_event
           (key, action, actor, pen_id, old_set_audience, old_read_audience, old_owner,
            old_updated_at, value_sha256)
         VALUES (?1, 'unset', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            old.key,
            who,
            actor,
            old.set_audience,
            old.read_audience,
            old_owner_id,
            old.updated_at,
            value_sha256
        ],
    )?;
    tx.commit()?;
    Ok(Some(old))
}

pub fn define(conn: &Connection, reader: &Reader, spec: ConfigSpec<'_>) -> Result<Item> {
    let key = normalize_key(spec.key)?;
    let value = normalize_value(spec.value)?;
    let set_aud = audience::validated(conn, spec.set_audience.as_str())?;
    let read_aud = audience::validated(conn, spec.read_audience.as_str())?;
    if set_aud.is_public() {
        return Err(Error::Invalid(
            "`set_audience` may not be `public`: a value anyone can write is not configuration"
                .into(),
        ));
    }
    let source = spec.source.trim();
    if source.is_empty() {
        return Err(Error::Invalid(
            "`config_define` needs a `source`: configuration is the trust root, and the reason for a \
             grant belongs on the row"
                .into(),
        ));
    }

    let guard = ConfigGuard::new(reader);
    let named = set_aud.parse().into_iter().chain(read_aud.parse());
    for target in named {
        if !guard.may_address(conn, &target.name)? {
            return Err(Error::Forbidden(format!(
                "may not name `{}` in a config audience: a pen can only grant what it can reach \
                 (itself, its subtree, or under the root's break-glass)",
                target.name
            )));
        }
    }

    let actor = spec.who.and_then(|w| pen::id(conn, w).ok().flatten());
    let mut granted_by = actor;
    if let Some(old) = load(conn, &key)? {
        let acl_changed = !old.set_audience.same(&set_aud);
        if acl_changed {
            guard.authorize_acl_change(conn, &old, spec.who)?;
        } else {
            guard.authorize(&old, WriteVerb::Redefine, spec.who)?;
            granted_by = stored_authority(conn, &key)?.0;
        }
    }

    conn.execute(
        "INSERT INTO config
            (key, value, set_audience, read_audience, owner, updated_at, source, granted_by)
         VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'), ?6, ?7)
         ON CONFLICT (key) DO UPDATE
            SET value = ?2,
                set_audience = ?3,
                read_audience = ?4,
                owner = ?5,
                updated_at = datetime('now'),
                source = ?6,
                granted_by = ?7",
        params![key, value, set_aud, read_aud, actor, source, granted_by],
    )?;
    load(conn, &key)?
        .ok_or_else(|| Error::NotFound(format!("config `{key}` vanished while writing it")))
}
