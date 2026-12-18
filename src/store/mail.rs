use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const MAX_BODY_BYTES: usize = 1 << 20;

pub const MAX_WAIT_SECONDS: u64 = 25;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub seq: i64,
    pub at: String,
    pub sender: String,
    pub subject: String,
    pub encoding: String,
    pub bytes: i64,
    /// Whether a body was ever delivered (`mail_next` / `mail_get`); search never moves it.
    #[serde(default)]
    pub read: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sent_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sent_under: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letter {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub recipient: String,
    pub body: String,
}

pub fn send(
    conn: &Connection,
    proven: &str,
    sender: &str,
    recipient: &str,
    subject: &str,
    body: &str,
    encoding: &str,
) -> Result<Envelope> {
    let sender = sender.trim();
    let recipient = recipient.trim().to_ascii_lowercase();
    let encoding = encoding.trim();
    let encoding = if encoding.is_empty() {
        "text"
    } else {
        encoding
    };

    if sender.is_empty() {
        return Err(Error::Invalid(
            "`sender` cannot be empty: say who is writing".into(),
        ));
    }
    may_send_as(conn, proven, sender)?;
    let sent_under = if proven.eq_ignore_ascii_case(sender) {
        None
    } else {
        grant_at(conn, sender, proven, "send")?
    };
    if recipient.is_empty() {
        return Err(Error::Invalid(
            "`recipient` cannot be empty: address a SELF (`stet`, `twine`), never a finger".into(),
        ));
    }
    if body.trim().is_empty() {
        return Err(Error::Invalid("`body` cannot be empty".into()));
    }
    let bytes = body.len();
    if bytes > MAX_BODY_BYTES {
        return Err(Error::Invalid(format!(
            "`body` is {bytes} bytes; the cap is {MAX_BODY_BYTES}. Put the artifact in object storage \
             and send a link plus a checksum."
        )));
    }

    conn.execute(
        "INSERT INTO mail (sender, recipient, subject, body, encoding, bytes, asserted_by, sent_under)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            sender,
            recipient,
            subject.trim(),
            body,
            encoding,
            bytes as i64,
            proven,
            sent_under
        ],
    )?;
    let seq = conn.last_insert_rowid();
    read_envelope(conn, seq)?.ok_or_else(|| Error::Invalid("letter vanished after insert".into()))
}

/// A page of the box, NEWEST FIRST: letters `seq < before`, at most `count`.
/// Paging is by `seq`; the `read` flag says whether a body was ever fetched and
/// filters nothing. The subject is cut to [`TITLE_CHARS`] because the page is a
/// view: the whole subject is in `mail_get`.
pub fn index(
    conn: &Connection,
    recipient: &str,
    before: Option<i64>,
    count: usize,
) -> Result<Vec<Envelope>> {
    let mut stmt = conn.prepare(
        "SELECT seq, at, sender, subject, encoding, bytes,
                CASE WHEN asserted_by IS NOT NULL AND lower(asserted_by) <> lower(sender)
                     THEN asserted_by END,
                sent_under, read
           FROM mail
          WHERE recipient = ?1 AND seq < ?2
          ORDER BY seq DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![
            recipient.trim().to_ascii_lowercase(),
            before.unwrap_or(i64::MAX),
            count as i64
        ],
        envelope_row,
    )?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(titled)
        .collect())
}

/// The same page shape as [`index`], but selected by words in the subject, body
/// or sender. A view, never a receipt: search must not move the `read` flag.
pub fn search(
    conn: &Connection,
    recipient: &str,
    needle: &str,
    before: Option<i64>,
    count: usize,
) -> Result<Vec<Envelope>> {
    let terms = search_terms(needle)?;
    let mut stmt = conn.prepare(
        "SELECT m.seq, m.at, m.sender, m.subject, m.encoding, m.bytes,
                CASE WHEN m.asserted_by IS NOT NULL AND lower(m.asserted_by) <> lower(m.sender)
                     THEN m.asserted_by END,
                m.sent_under, m.read
           FROM mail_fts f
           JOIN mail m ON m.rowid = f.rowid
          WHERE mail_fts MATCH ?1 AND m.recipient = ?2 AND m.seq < ?3
          ORDER BY m.seq DESC LIMIT ?4",
    )?;
    let rows = stmt.query_map(
        params![
            terms,
            recipient.trim().to_ascii_lowercase(),
            before.unwrap_or(i64::MAX),
            count as i64
        ],
        envelope_row,
    )?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(titled)
        .collect())
}

fn envelope_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Envelope> {
    Ok(Envelope {
        seq: r.get(0)?,
        at: r.get(1)?,
        sender: r.get(2)?,
        subject: r.get(3)?,
        encoding: r.get(4)?,
        bytes: r.get(5)?,
        sent_by: r.get(6)?,
        sent_under: r.get(7)?,
        read: r.get(8)?,
    })
}

/// The one place the index's subject is shortened. 70 characters, ellipsis included.
pub const TITLE_CHARS: usize = 70;

fn titled(mut envelope: Envelope) -> Envelope {
    if envelope.subject.chars().count() > TITLE_CHARS {
        let kept: String = envelope.subject.chars().take(TITLE_CHARS - 1).collect();
        envelope.subject = format!("{kept}…");
    }
    envelope
}

fn search_terms(needle: &str) -> Result<String> {
    let parts: Vec<String> = needle
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(Error::Invalid("`needle` has no searchable terms".into()));
    }
    if let Some(short) = parts.iter().find(|t| t.len() < 2) {
        return Err(Error::Invalid(format!(
            "`{short}` is a single character: a one-letter term is not a word search. Use a longer \
             fragment."
        )));
    }
    Ok(parts
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" AND "))
}

/// The key lookup: one letter, body whole, and the flag set as it is delivered.
/// Idempotent — fetching twice marks it once. The box is the recipient's, so a
/// `seq` from another pen's spool is not found, never merely unreadable.
pub fn get(conn: &mut Connection, recipient: &str, seq: i64) -> Result<(Option<Letter>, i64)> {
    let recipient = recipient.trim().to_ascii_lowercase();
    let tx = conn.transaction()?;
    let mut letter = read(&tx, seq)?.filter(|l| l.recipient.eq_ignore_ascii_case(&recipient));
    if letter.is_some() {
        tx.execute(
            "UPDATE mail SET read = 1 WHERE seq = ?1 AND read = 0",
            params![seq],
        )?;
    }
    let unread = unread(&tx, &recipient)?;
    tx.commit()?;
    if let Some(letter) = letter.as_mut() {
        letter.envelope.read = true;
    }
    Ok((letter, unread))
}

/// The queue: the OLDEST unread letter `seq > after`, body included, marked read
/// in the same transaction that selects it. `after` is a join handshake, used
/// once; afterwards the flag is the bookkeeping. Returns the letter (or none when
/// the queue is empty) and the box's remaining unread count.
pub fn next(
    conn: &mut Connection,
    recipient: &str,
    after: Option<i64>,
) -> Result<(Option<Letter>, i64)> {
    let recipient = recipient.trim().to_ascii_lowercase();
    let tx = conn.transaction()?;
    let seq: Option<i64> = tx
        .query_row(
            "SELECT seq FROM mail
              WHERE recipient = ?1 AND read = 0 AND seq > ?2
              ORDER BY seq LIMIT 1",
            params![recipient, after.unwrap_or(0)],
            |r| r.get(0),
        )
        .optional()?;
    let mut letter = match seq {
        Some(seq) => {
            tx.execute("UPDATE mail SET read = 1 WHERE seq = ?1", params![seq])?;
            read(&tx, seq)?
        }
        None => None,
    };
    let unread = unread(&tx, &recipient)?;
    tx.commit()?;
    if let Some(letter) = letter.as_mut() {
        letter.envelope.read = true;
    }
    Ok((letter, unread))
}

/// The owner has fetched this letter's body. Idempotent.
pub fn mark_read(conn: &Connection, seq: i64) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE mail SET read = 1 WHERE seq = ?1 AND read = 0",
        params![seq],
    )?)
}

/// A LETTER COUNT: how many letters in this box are still marked unread.
pub fn unread(conn: &Connection, recipient: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM mail WHERE recipient = ?1 AND read = 0",
        params![recipient.trim().to_ascii_lowercase()],
        |r| r.get(0),
    )?)
}

pub fn read(conn: &Connection, seq: i64) -> Result<Option<Letter>> {
    Ok(conn
        .query_row(
            "SELECT seq, at, sender, recipient, subject, encoding, bytes, body,
                    CASE WHEN asserted_by IS NOT NULL AND lower(asserted_by) <> lower(sender)
                         THEN asserted_by END,
                    sent_under, read
               FROM mail WHERE seq = ?1",
            params![seq],
            |r| {
                Ok(Letter {
                    envelope: Envelope {
                        seq: r.get(0)?,
                        at: r.get(1)?,
                        sender: r.get(2)?,
                        subject: r.get(4)?,
                        encoding: r.get(5)?,
                        bytes: r.get(6)?,
                        read: r.get(10)?,
                        sent_by: r.get(8)?,
                        sent_under: r.get(9)?,
                    },
                    recipient: r.get(3)?,
                    body: r.get(7)?,
                })
            },
        )
        .optional()?)
}

pub fn prune(conn: &Connection, keep_days: i64) -> Result<usize> {
    if keep_days <= 0 {
        return Err(Error::Invalid("`keep_days` must be positive".into()));
    }
    Ok(conn.execute(
        "DELETE FROM mail WHERE at < datetime('now', ?1)",
        params![format!("-{keep_days} days")],
    )?)
}

pub fn head(conn: &Connection, recipient: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM mail WHERE recipient = ?1",
        params![recipient.trim().to_ascii_lowercase()],
        |r| r.get(0),
    )?)
}

fn read_envelope(conn: &Connection, seq: i64) -> Result<Option<Envelope>> {
    Ok(read(conn, seq)?.map(|l| l.envelope))
}

const SCOPES: [&str; 1] = ["send"];

#[derive(Debug, Clone, Serialize)]
pub struct Surrogate {
    pub grantor: String,
    pub surrogate: String,
    pub scopes: String,
    pub granted_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn scopes_valid(scopes: &str) -> Option<String> {
    let cleaned: Vec<String> = scopes
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return None;
    }
    Some(cleaned.join(","))
}

pub fn grant(
    conn: &Connection,
    grantor: &str,
    surrogate: &str,
    scopes: &str,
    expires_at: Option<&str>,
    note: Option<&str>,
) -> Result<Surrogate> {
    let (grantor, surrogate) = (grantor.trim(), surrogate.trim());
    if grantor.is_empty() || surrogate.is_empty() {
        return Err(Error::Invalid(
            "a grant needs a grantor and a surrogate".into(),
        ));
    }
    if grantor.eq_ignore_ascii_case(surrogate) {
        return Err(Error::Invalid(
            "a pen does not need a grant to speak as itself".into(),
        ));
    }
    let scopes = scopes_valid(scopes)
        .ok_or_else(|| Error::Invalid("scopes must be a comma list of: send".into()))?;
    let expires_at = match expires_at {
        Some(raw) => Some(crate::store::clock::canonical_deadline(conn, raw)?),
        None => None,
    };

    conn.execute(
        "INSERT INTO mail_surrogate (grantor, surrogate, scopes, expires_at, note)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(grantor, surrogate) DO UPDATE SET
             scopes = excluded.scopes,
             expires_at = excluded.expires_at,
             granted_at = datetime('now'),
             revoked_at = NULL,
             note = excluded.note",
        params![grantor, surrogate, scopes, expires_at, note],
    )?;

    conn.query_row(
        "SELECT grantor, surrogate, scopes, granted_at, expires_at, revoked_at, note
           FROM mail_surrogate WHERE grantor = ?1 AND surrogate = ?2",
        params![grantor, surrogate],
        |r| {
            Ok(Surrogate {
                grantor: r.get(0)?,
                surrogate: r.get(1)?,
                scopes: r.get(2)?,
                granted_at: r.get(3)?,
                expires_at: r.get(4)?,
                revoked_at: r.get(5)?,
                note: r.get(6)?,
            })
        },
    )
    .map_err(Into::into)
}

pub fn revoke(conn: &Connection, grantor: &str, surrogate: &str) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE mail_surrogate SET revoked_at = datetime('now')
          WHERE lower(grantor) = lower(?1) AND lower(surrogate) = lower(?2)
            AND revoked_at IS NULL",
        params![grantor.trim(), surrogate.trim()],
    )?)
}

pub fn surrogates_of(conn: &Connection, surrogate: &str) -> Result<Vec<Surrogate>> {
    let mut stmt = conn.prepare(
        "SELECT grantor, surrogate, scopes, granted_at, expires_at, revoked_at, note
           FROM mail_surrogate WHERE lower(surrogate) = lower(?1)
          ORDER BY grantor",
    )?;
    let rows = stmt.query_map(params![surrogate.trim()], |r| {
        Ok(Surrogate {
            grantor: r.get(0)?,
            surrogate: r.get(1)?,
            scopes: r.get(2)?,
            granted_at: r.get(3)?,
            expires_at: r.get(4)?,
            revoked_at: r.get(5)?,
            note: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn grant_at(
    conn: &Connection,
    grantor: &str,
    surrogate: &str,
    scope: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT granted_at FROM mail_surrogate
              WHERE lower(grantor) = lower(?1)
                AND lower(surrogate) = lower(?2)
                AND revoked_at IS NULL
                AND (expires_at IS NULL OR datetime(expires_at) > datetime('now'))
                AND instr(',' || replace(scopes, ' ', '') || ',', ',' || ?3 || ',') > 0",
            params![grantor.trim(), surrogate.trim(), scope],
            |r| r.get(0),
        )
        .optional()?)
}

fn live_grant(conn: &Connection, grantor: &str, surrogate: &str, scope: &str) -> Result<bool> {
    Ok(grant_at(conn, grantor, surrogate, scope)?.is_some())
}

pub fn may_send_as(conn: &Connection, proven: &str, sender: &str) -> Result<()> {
    if proven.eq_ignore_ascii_case(sender) {
        return Ok(());
    }
    if live_grant(conn, sender, proven, "send")? {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "refused: `{proven}` may not send as `{sender}`. A letter on another pen's behalf needs a \
         live `send` grant from them (`mail_surrogate_grant`)."
    )))
}

/// One owner per spool: no grant may open another pen's letters.
pub fn may_open_box(reader: &str, requested: &str) -> Result<()> {
    if reader.eq_ignore_ascii_case(requested.trim()) {
        return Ok(());
    }
    Err(Error::Forbidden(format!(
        "`{reader}` may not read `{requested}`'s mail — only the recipient may"
    )))
}

pub fn may_read_box(_conn: &Connection, reader: &str, requested: &str) -> Result<bool> {
    Ok(reader.eq_ignore_ascii_case(requested))
}
