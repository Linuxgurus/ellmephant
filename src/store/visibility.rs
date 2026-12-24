//! One audience resolver: every row-scoped visibility check goes through here.
//!
//! A key's audience is the live row's, or — when the row is gone — the newest version
//! snapshot's, so a deleted private key does not spring back into view. The deadline check
//! (`keep_until`) lives in the same gate; callers never re-implement the fallback or compare
//! an audience string themselves.

use rusqlite::Connection;

use crate::names::Audience;
use crate::store::audience::Reader;
use crate::store::clock;

/// The audience class of a key at the current instant: the live row if it exists, otherwise
/// the newest version snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudienceRow {
    pub audience: Audience,
    pub keep_until: Option<String>,
}

/// The single seam that turns a reader plus a key into "may see / may not see".
pub struct AudienceResolver<'a> {
    reader: &'a Reader,
}

impl<'a> AudienceResolver<'a> {
    pub fn new(reader: &'a Reader) -> Self {
        Self { reader }
    }

    pub fn reader(&self) -> &'a Reader {
        self.reader
    }

    /// Resolve the row's audience, preferring the live row and falling back to the newest
    /// version snapshot for a deleted key. `None` means neither table knows the key.
    pub fn row(&self, conn: &Connection, key: &str) -> crate::error::Result<Option<AudienceRow>> {
        if let Some(mem) = crate::store::get(conn, key)? {
            return Ok(Some(AudienceRow {
                audience: mem.audience,
                keep_until: mem.keep_until,
            }));
        }
        Ok(
            crate::store::version::read_latest(conn, crate::store::links::Kind::Memory, key)?.map(
                |snap| AudienceRow {
                    audience: snap
                        .get("audience")
                        .and_then(|a| a.as_str())
                        .and_then(|a| Audience::new(a).ok())
                        .unwrap_or_default(),
                    keep_until: snap
                        .get("keep_until")
                        .and_then(|k| k.as_str())
                        .map(str::to_string),
                },
            ),
        )
    }

    /// Apply the reader's audience policy and the row's deadline to a resolved row.
    pub fn sees(&self, row: &AudienceRow, now: &str) -> bool {
        self.reader
            .sees_live(&row.audience, row.keep_until.as_deref(), now)
    }

    /// Whether `key` is visible at the caller-provided instant.
    pub fn allows_at(&self, conn: &Connection, key: &str, now: &str) -> crate::error::Result<bool> {
        Ok(self.row(conn, key)?.is_some_and(|row| self.sees(&row, now)))
    }

    /// Whether `key` is visible now.
    pub fn allows(&self, conn: &Connection, key: &str) -> crate::error::Result<bool> {
        let now = clock::now(conn)?;
        self.allows_at(conn, key, &now)
    }
}
