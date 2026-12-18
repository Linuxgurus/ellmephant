use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::values::{Class, Clock, Gate, Membership};
use crate::error::{Error, Result};
use crate::names::{ChannelKey, Pen};
use crate::store::pen;

#[derive(Debug, Clone, Serialize)]
pub struct Breach {
    pub channel: ChannelKey,
    pub seq: i64,
    pub gate: String,
    pub since: String,
    pub misses: i64,
    pub age_secs: i64,
    pub lock_age_secs: i64,
    pub lock_max_secs: i64,
}

pub fn breach(conn: &Connection, pen: &Pen) -> Result<Option<Breach>> {
    let id = pen::require(conn, pen)?;
    let membership = Membership::sql_predicate("c", "d.pen_id");
    let since = Clock::sql_since("c.clock", "d");
    let clock = Clock::sql_breach_condition("c.clock", "d", "c.grace_secs");
    let sql = format!(
        "SELECT c.key, m.seq, c.gate,
                {since} AS since,
                d.misses,
                strftime('%s', 'now') - strftime('%s', {since}) AS age_secs,
                strftime('%s', 'now')
                  - strftime('%s', COALESCE(d.presented_at, d.available_at)) AS lock_age_secs,
                c.lock_max_secs
           FROM channel_delivery d
           JOIN channel_message m ON m.seq = d.seq
           JOIN channel c ON c.key = m.channel
          WHERE d.pen_id = ?1
            AND d.fetched_at IS NULL
            AND c.gate <> '{}'
            AND {membership}
            AND d.misses >= c.misses_to_gate
            AND {clock}
          ORDER BY m.seq
          LIMIT 1",
        Gate::None.as_str()
    );
    let found = conn
        .query_row(&sql, params![id], |r| {
            Ok(Breach {
                channel: r.get(0)?,
                seq: r.get(1)?,
                gate: r.get(2)?,
                since: r.get(3)?,
                misses: r.get(4)?,
                age_secs: r.get(5)?,
                lock_age_secs: r.get(6)?,
                lock_max_secs: r.get(7)?,
            })
        })
        .optional()?;
    Ok(found)
}

pub fn gate(conn: &Connection, pen: &Pen, class: Class) -> Result<()> {
    match breach(conn, pen) {
        Ok(Some(b)) if class.gated_by(Gate::parse(&b.gate).unwrap_or(Gate::None)) => {
            if b.lock_max_secs > 0 && b.lock_age_secs >= b.lock_max_secs {
                if let Ok(id) = pen::require(conn, pen) {
                    let tx = conn.unchecked_transaction();
                    if let Ok(tx) = tx {
                        let _ = tx.execute(
                            "UPDATE channel_delivery
                                SET misses = 0, presented_at = NULL
                              WHERE seq = ?1 AND pen_id = ?2",
                            params![b.seq, id],
                        );
                        let _ = tx.execute(
                            "INSERT INTO channel_event (channel, pen_id, action, was, now)
                             VALUES (?1, ?2, 'expiry', ?3, 'released')",
                            params![b.channel, id, format!("lock_age_secs={}", b.lock_age_secs)],
                        );
                        let _ = tx.commit();
                    }
                }
                tracing::warn!(
                    pen = %pen,
                    channel = %b.channel,
                    seq = b.seq,
                    lock_age_secs = b.lock_age_secs,
                    "ellmechat lock expired without a fetch; released and recorded"
                );
                return Ok(());
            }
            Err(Error::Invalid(format!(
                "refused: #{} message {} was offered {} time(s) and has not been fetched \
                 (since {}). The store has moved since you last listened; fetch the channel \
                 before changing the record. Reading is always allowed.",
                b.channel, b.seq, b.misses, b.since
            )))
        }
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!(pen = %pen, error = %e, "gate could not read its ledger; failing open");
            Ok(())
        }
    }
}
