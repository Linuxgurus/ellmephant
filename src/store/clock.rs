//! The store's one clock: UTC, `YYYY-MM-DD HH:MM:SS`, compared lexically — the
//! same format `expires_at` and `created` already use. A deadline is a promise
//! about an instant, so a bare date is refused: it has a midnight and a timezone,
//! and both are wrong somewhere.

use std::sync::OnceLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

pub const FORMAT: &str = "YYYY-MM-DD HH:MM:SS";

pub fn now(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT datetime('now')", [], |r| r.get(0))?)
}

/// Return the canonical UTC stamp, or refuse. SQLite does the calendar
/// arithmetic: a value that does not survive `datetime(?1)` unchanged is not a
/// timestamp in this store's format (a bare date normalises, and is refused).
pub fn canonical(conn: &Connection, raw: &str) -> Result<String> {
    let stamp = raw.trim();
    let normal: Option<String> = conn
        .query_row("SELECT datetime(?1)", params![stamp], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten();
    match normal {
        Some(normal) if normal == stamp => Ok(normal),
        _ => Err(Error::Invalid(format!(
            "`{raw}` is not a UTC timestamp. Use `{FORMAT}` (e.g. `2027-01-31 00:00:00`); a bare \
             date is refused because its midnight and its timezone are both a choice the caller \
             must make explicitly."
        ))),
    }
}

/// Return the canonical UTC stamp for a deadline, accepting either the store's
/// `YYYY-MM-DD HH:MM:SS` form or RFC3339 (e.g. `2027-01-31T00:00:00Z`, with a
/// timezone offset converted to UTC). Anything else is refused.
pub fn canonical_deadline(conn: &Connection, raw: &str) -> Result<String> {
    let stamp = raw.trim();
    if let Ok(canonical) = canonical(conn, stamp) {
        return Ok(canonical);
    }
    static RFC3339: OnceLock<Regex> = OnceLock::new();
    let re = RFC3339.get_or_init(|| {
        Regex::new(
            r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[Tt]([0-9]{2}:[0-9]{2}:[0-9]{2})(?:\.[0-9]+)?([Zz]|[+-][0-9]{2}:[0-9]{2})$",
        )
        .expect("deadline regex")
    });
    if let Some(caps) = re.captures(stamp) {
        let normal: Option<String> = conn
            .query_row("SELECT datetime(?1)", params![stamp], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten();
        let local: Option<String> = conn
            .query_row("SELECT datetime(?1)", params![&stamp[..19]], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten();
        let wanted = format!("{} {}", &caps[1], &caps[2]);
        if let (Some(normal), Some(local)) = (normal, local)
            && normal.len() == 19
            && local == wanted
        {
            return Ok(normal);
        }
    }
    Err(Error::Invalid(format!(
        "`{raw}` is not a valid deadline. Use an RFC3339 timestamp such as `2027-01-31T00:00:00Z` \
         (or the store's UTC form `YYYY-MM-DD HH:MM:SS`, e.g. `2027-01-31 00:00:00`)."
    )))
}

/// Is a row with this deadline still readable at `now`? A missing deadline never expires.
pub fn live(keep_until: Option<&str>, now: &str) -> bool {
    match keep_until {
        None => true,
        Some(stamp) => stamp > now,
    }
}

/// The earlier of two deadlines, for a merge or fold: absorbing an expiring body
/// into a permanent one would launder the promise its author made.
pub fn earlier(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if x <= y { x } else { y }.to_string()),
        (Some(x), None) => Some(x.to_string()),
        (None, Some(y)) => Some(y.to_string()),
        (None, None) => None,
    }
}
