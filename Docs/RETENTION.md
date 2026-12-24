# Retention: what "forgotten" can honestly promise

**Status:** decision record, 2026-12-13, issue #51. `keep_until` is implemented in migration 0048
(#320): the read filter and the sweep are live, and §7's sentence is copied verbatim into
`memory_upsert`'s `keep_until` parameter. `recheck_by` was added in migration 0063 and removed
with the rest of the consistency subsystem in migration 0068 (#442): no field, route, parameter
or due queue remains.

**Decision in one line:** one live field on `memory`: `keep_until` (a hard deadline: purge with
no version and no tombstone, a read-time filter, an honest backup window of **7 days**). The
`recheck_by` soft-doubt field that originally shipped beside it is retired (#442). No
`review_after`.

## 1. The line this reverses

`mail_prune` currently says:

> ★ THIS IS WHAT MAKES A MAILBOX NOT A MEMORY STORE: a memory is kept because it is TRUE, a letter
> is kept because NOBODY HAS READ IT YET — so once nobody plausibly will, it should go. Memories
> have no such path.

The last sentence stopped being true with this decision. It was amended in the same change that
shipped the field (#320): the description now says a memory never ends from being unread, only at a
deadline its writer declared. The reversal is deliberate, and it is narrower than it looks:

- a memory is still kept because it is **true** — expiry does not rank truth, and a deadline never
  makes a memory false;
- what the store now admits is that the **writer** can know, at write time, that a truth has a shelf
  life (a session's working notes, someone's temporary circumstance, a credential about to rotate);
- the reversal is therefore not "memories expire because they are old". It is "a memory may carry
  its own end, declared by the pen that asserted it". Popularity, age and disuse still expire
  nothing.

`MULTI-KIND-EMBEDDINGS.md` declares retention **per kind**, and puts `memory` in the tombstone tier
because "its content may be wanted as history". A deadline is the row arguing its own exception: a
document that was written to be forgotten has not earned a tombstone. That is the per-document
override the issue asked for, and it belongs in that document as a fourth tier: *memory with a
deadline → purge*.

## 2. Two clocks: retention and a chore

| | `keep_until` | `review_after` (rejected) |
|---|---|---|
| what it is | a promise about **retention** | a chore for a person |
| after the date | the row is gone | the row is unchanged |
| destroys anything | yes | no |
| who consumes it | read filter, then the sweep | nobody — a human's calendar is not a surface this store has |

`review_after` is rejected because it has **no consumer**: it says "someone should look", and the
only party who could act on that is a person with a calendar, which is not a surface this store has.
A deadline already generates the reminder it wanted (§6 lists rows expiring within seven days), so
the column would be a hand-set copy of a fact the sweep can compute.

A third candidate, `recheck_by` — a writer-declared soft-doubt deadline with a due queue and a
recheck action — was added in migration 0063 but never acquired a writer or a reader, and was
removed with the consistency subsystem in migration 0068 (#442). Ordinary links and search already
find rot; there is no replacement queue.

## 3. The shape: field, not verb

1. **A field on the document.** `keep_until TEXT` on `memory`, nullable and indexed (read by the
   scope predicate). A verb would need a column anyway — the read filter and the sweep both have to
   see the deadline without the writer being present — and a one-shot `memory_expire` would make
   the promise depend on the tool call succeeding.
2. **Set by the writer, changed by re-asserting.** `keep_until` is a parameter of the write that
   creates the row. There is no separate gate: changing it is a write, so the store's existing
   ownership rules govern it, and the old date survives in the version the rewrite snapshots.
   *Extending* means upserting the memory again with a later date — which is philosophically right:
   you keep it because you are still asserting it. *Shortening* is allowed by the same authority;
   it takes a row away sooner, and it does so visibly.
3. **Memory only.** Not project-tagged memories (an expiring project would silently dissolve the home of rows
   that never agreed to die) and not `mail` (which already has `keep_days`, `mail_prune`, and a
   deletion promise to a *reader* — a second clock there would be two promises about one letter).
4. **A timestamp, not a date.** Stored in the store's own format, `YYYY-MM-DD HH:MM:SS` (SQLite
   `datetime('now')`, UTC), compared lexically — the same clock `expires_at` already uses for
   claims and sessions. A bare date has a midnight and a timezone, and both are wrong somewhere;
   "expires at the end of the 30th" is a choice the caller must make explicitly.
5. **Append and fold carry it.** `memory_append` keeps the existing deadline unless a new one is
   given. A row may not be folded or merged into a *longer* life than its own: `memory_merge` /
   `memory_fold` take the **earlier** `keep_until`, or refuse. Absorbing an expiring body into a
   permanent one would launder the promise the author made.

## 4. What the purge destroys

A hard expiry is **not** `memory_delete`. The delete doc's promise — "Nothing is LOST: the delete
snapshots the state it removes first" — is exactly what expiry must not do. When the sweep reaches
an expired row it does all of the following in one transaction:

- **no version**: it does not snapshot; it calls `version::erase(key)`, so every earlier version of
  the key goes too (including the history FTS rows);
- **the row**: `DELETE FROM memory`, and the FTS row goes with it through the existing trigger;
- **no tombstone**: `index::vec::purge(id)` — never `index::vec::delete`, which is the move into the
  graveyard. `deleted` search and `memory_history` must find nothing, by meaning or by name;
- **no queue row**: `encode::forget(keyslug)`, and the refill rule cannot resurrect it because
  `encode::missing()` only reads rows in `memory`;
- **the links**: links *from* the row go; links *to* it become dangling, exactly as a delete leaves
  them. This is a cost, not a bug: `memory_stats.dangling` reports it, and the pre-expiry report
  (§6) is where a `[[key]]` pointing at a dying memory is seen while it can still be repaired.

There is no log line and no audit row: an audit row naming the key would be the tombstone by another
name. The sweep's own count is the only trace.

## 5. The promise is the read filter; the sweep is only the space

Expiry takes effect at the instant, not at the next maintenance pass. The filter is
`keep_until IS NULL OR keep_until > datetime('now')`, and it is added to the two places every read
already passes through, not to each tool:

- `audience::Reader` / `Reader::sees` — so `memory_get`, `memory_history`, and every key-addressed
  read answer `NotFound`, including a read of a past version by key (a version is not a loophole:
  while the row is expired-but-unswept its key is dead, and after the sweep its versions are gone);
- `audience::Scope`'s predicate and `Reader::visible_ids` — so search, stats, backlinks, unowned and
  every count inherit it in one place. A vector hit is filtered by `visible_ids` even before the
  vector is purged, so a lagging sweep cannot disclose through search.

The sweep then reclaims the space on a timer (on start and hourly) and through an operator path
(`ellmephant expire`); it is not an MCP tool, because a deadline is not a command and no pen needs
to be present for it to be kept.

## 6. The limit: backups (the measured window)

This is the part that must not be guessed, and it is measured:

| tier | value | source |
|---|---|---|
| in-store consistent snapshot | every **6 h**, one file, overwritten each pass | `src/store/snapshot.rs` — `ELLMEPHANT_SNAPSHOT_HOURS`, default 6 (`snapshot::every`) |
| snapshot mechanism | `VACUUM INTO snapshot/memory.db`, atomic rename | `snapshot::write`, same file |
| off-cluster copy | **daily 18:00 UTC**, `ttl = "168h"`, `defaultVolumesToFsBackup = true` | `terraform/soma/backup.tf` (`backup_cron = "0 18 * * *"`, brain `Schedule`) |

So **W = 168 h (7 days)**. A row purged at time *P* was last captured by the backup taken before
*P*, which expires 168 h after *that* — at most 7 days after the purge. The in-store snapshot holds
it for at most 6 hours and is itself inside the volume Velero copies.

Below Velero this store makes no promise: the Longhorn replica/snapshot layer and the object store's
own lifecycle are not the ellmephant's to speak for, and neither is the fact that the row is
plaintext in every copy (the `private` audience says the same thing). That is why the guarantee
sentence names the two tiers it can see and stops.

## 7. The guarantee, verbatim

As it appears in the `keep_until` parameter of `memory_upsert` (and in `memory_delete`'s
description, as the contrast):

> `keep_until` is a promise the store keeps: after that instant the row is gone from the live store
> — no read returns it, no version survives it, no tombstone remembers its key, and the queue cannot
> re-embed it. It is not gone from the world: the consistent snapshot holds it for up to 6 hours and
> the daily off-cluster backup for up to 7 days (168h TTL), and this store promises nothing beyond
> that window.

## 8. The seven questions

| # | question | answer | why |
|---|---|---|---|
| 1 | field or verb; may it be extended? | **field**, set at write, extended by re-asserting before the date | the deadline must outlive the writer; after the date the key is free and a new row starts with no history |
| 2 | who may set it | the writer at creation; afterwards anyone the existing write rules allow (owner, ancestor) | it is part of an assertion, not a separate act; no new gate |
| 3 | date or timestamp | **timestamp**, UTC, `datetime('now')` format | a date has a midnight and a timezone, and both are wrong somewhere |
| 4 | does usage save it | **no** | expiry is intent, not popularity; the pre-expiry report shows `visits`/`times_useful` so the owner can still extend it |
| 5 | project-tagged memories and mail | **no** to both | a project must not dissolve its members' home; mail already has `keep_days` and a promise to a person |
| 6 | what `/health` and `memory_stats` report | `memory_stats`: `expiring_7d` (live rows inside the window), `expired_unswept` (past the date, physically present); `/health`: `expired_unswept` | a non-zero `expired_unswept` is the sweep being behind — a health fact, and invisible to readers because of §5; per-row `keep_until` rides in `memory_get` |
| 7 | a default for a retiring self | **no default** | retirement already offers `rows: delete` + `history: purge`, which is the deliberate hard path; a timer would destroy the memorial before anyone could read it |

## 9. What this leaves open

- The migration number and the exact index (`0048`, `idx_memory_keep_until`) are the
  implementation's to pick; the read filter lands with the column, in the same change.
- Whether the sweep runs in-process or from the bell is an ops choice; the promise does not depend
  on it, because the filter is what hides the row.
- A row that must go **now** already has a path: `memory_delete` then `memory_history_erase` (or
  `retire` with `rows: delete, history: purge`). `keep_until` adds only the unattended future, not
  a new authority.


## Version history retention (#449)

`memory_version` and its word index (`history_fts`) are bounded by a keep-N policy per key:
`history_keep` in `config.toml` (default 3; minimum 1). The sweep runs on open, hourly alongside
`keep_until`, and via `ellmephant history prune [--keep N]`; it deletes older snapshots and their
`history_fts` rows, then runs FTS5 `optimize` to compact the index. The newest N snapshots stay
addressable to `memory_history`, `memory_get version=N`, `memory_diff` and
`memory_history_search`. An orphaned key (memory row gone) keeps its newest snapshot, which is the
only copy of its last state. `memory_stats`, `memory_health` and the `/health` probe report the
retained version rows/bytes (and `memory_stats`/`doctor` also report the `history_fts` mirror).
Manual `memory_history_erase keep=N` remains available and still enforces per-row ownership and
protected leases; the configured sweep is a store-housekeeping policy, not a pen write.
