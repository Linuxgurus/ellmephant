# Maintenance — machinery passes

Hygiene curates the store's **content**; maintenance repairs its **machinery**. The derived
registry answers what hygiene types can run and when they last ran (`hygiene_index` / `GET /hygiene`).
This page is the equivalent inventory for machinery: what each pass is, what it costs, how you know
it is due, and how you know it worked. Nothing here is stored state — due-ness is measured from the
store or the host at the time you ask.

## Quick map

| pass | cost | how you know it is due | how you know it worked |
| --- | --- | --- | --- |
| Encode queue drain | low | `/health` shows `encode_pending` growing, `encode_oldest_s` climbing, or `encode_failed > 0` | `encode_pending` falls to the normal trickle and `encode_failed` is 0; `doctor` shows vectors matching memories |
| Expiry sweep | low | `/health` or `memory_stats` shows `expired_unswept > 0` | `ellmephant expire` reports removed rows; the counter drops to 0 |
| History retention | moderate | `doctor` / `memory_health` show versions per key above `history_keep`, or `version_orphans > 0` | `ellmephant history prune` reports the kept N and remaining rows; `version_orphans` is 0 |
| Derived index rebuild | high | `doctor` reports projection stale or vectors missing; model/dim/instruction changed | `doctor` projection current, vectors match live rows, `/health` vectors equals memories |
| Weight cache verification | moderate | after an image/model move, a corrupt-file suspicion, or periodically on a cold cache | `ellmephant doctor --verify` and `ellmephant model status --verify` pass; weights show full file count |
| Record shelf prune | low | `record_list` / `record_digest` shows digested rows or expired observations; record table grows | `record_prune` reports deleted counts; `record_list` shows no stale rows |
| Mail prune | low | `mail_index` grows without bound, or retention policy says old letters are past keep | `mail_prune` reports removed count; `mail_index` no longer lists them |
| Short-term expiry | low | `/short-term` or `/health` shows expired pending rows, or `short_term_report` shows backlog | expired rows move to `short_term_discard`; `short_term_pending` reflects only live items |
| Store integrity check | moderate | after a crash, a failed write, an image upgrade, or before trusting a backup | `PRAGMA integrity_check` on a WAL-complete copy returns `ok`; `doctor` opens and reports schema/index state |
| Snapshot / backup verification | moderate | backup schedule fires or before an upgrade | snapshot exists, opens read-only, and answers `/health`; restore drill reads known keys |

## Details

### Encode queue drain

Writes upsert and schedule; the background encode worker drains the queue. A non-empty
`encode_pending` is normal load. A **growing `encode_oldest_s`** means the worker is not running or
not keeping up; **`encode_failed > 0`** is a defect because the encoder exhausted its retries and the
document is unsearchable until rewritten. Check `GET /health?format=json`. Recovery is normally
automatic (restart the worker/pod); `POST /reembed` queues a rebuild if the index itself is suspect.

### Expiry sweep

`keep_until` hides expired rows from readers immediately; the periodic sweep reclaims the rows. Due
when `memory_stats.expired_unswept` or `/health` is non-zero. Run `ellmephant expire` (or let the
hourly sweep run). It removes expired rows with no version or tombstone.

### History retention

`memory_version` keeps the newest `history_keep` snapshots per key (default 3) and prunes on open,
hourly, and via CLI. Due when `doctor` or `memory_health` shows version rows/bytes above the
expected keep-N, or orphan versions remain for deleted keys. Run `ellmephant history prune [--keep N]`.
It also compacts the history word index. Verify by re-running `doctor` and checking the orphan count
is 0 and versions stay at the policy.

### Derived index rebuild

Everything above `memory` (vectors, links, queues) is derived. Due when `ellmephant doctor` says the
projection is stale, when the embedder model/dimension/instruction changes, or when `/health` shows
fewer vectors than live memories after the queue has had time to drain. `memory_reembed` / `POST
/reembed` queues every row that owes a vector; the worker does the work without a write outage. It
drops and recreates the vector table only when the embedder width changes. Verify with `doctor`
(projection current, vector count tracks live rows) and `/health?format=json`.

### Weight cache verification

Weights are sha-pinned data under `<home>/models/`. Due after an image/model change, a suspected
corrupt file, or on a host with a cold cache. `ellmephant doctor --verify` re-hashes the configured
model's files; `ellmephant model status --verify` does the same for the cache entry. A bad file is
reported by name; `ellmephant model fetch --force` repairs it when online. Verify by repeating the
check with all files present and valid.

### Record shelf prune

Records are a buffer: digest consumes closed traces, prune removes digested occurrences and expired
observations. Due when `record_list` or `record_digest` shows accumulated digested rows or expired
observations. `record_prune` defaults to dry-run; pass `apply=true` after reviewing counts. Verify by
listing again.

### Mail prune

Letters are kept for a reader and expire by policy, not by being unread. Due when a box grows past
its retention window. Use `mail_prune` (dry-run first) to remove old letters. Verify with
`mail_index`/`mail_head` that only intended rows were removed.

### Short-term expiry

Pending short-term items past expiration should not linger. Due when `short_term_report` or
`/short-term` shows stale pending rows, or `/health` reports pending unencoded rows not draining.
The queue verbs and periodic sweeps move expired items to `short_term_discard`; inspect the report
and confirm expired rows are gone from pending.

### Store integrity check

Never run `integrity_check` against a live file copied mid-write — a hot copy is torn by
construction. Due after a crash, a failed write, or before trusting a backup. Take a **WAL-complete**
copy (SQLite backup API or checkpointed snapshot with its WAL), then run `PRAGMA integrity_check` on
the copy. Verify it returns `ok` and that `ellmephant --home <copy> doctor` opens it and reports the
expected schema and counts.

### Snapshot / backup verification

A backup is not proven until it opens. Due when the snapshot job fires and before an upgrade. Open
the snapshot read-only and run `/health`/`doctor`, then read a known key to prove the body is
present. Verify the answer is ready and the known key matches.

## Related

- `hygiene_index` / `GET /hygiene` — the derived hygiene type registry (what can run, cost, last run,
  open triggers, next action).
- `memory_health`, `memory_stats`, `GET /health`, `GET /metrics` — current counters and readiness.
- `ellmephant doctor [--verify]` — schema, weights, vector projection, versions and index health.
- `Docs/RETENTION.md` — version and expiry retention policy detail.
