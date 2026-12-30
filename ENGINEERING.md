# Engineering notes

Internals, design rationale, and development workflow. For the normative specification see
[`SPEC.md`](SPEC.md); for build and install steps see [`INSTALL.md`](INSTALL.md).

- [Design principles](#design-principles)
- [Architecture](#architecture)
- [Storage model](#storage-model)
- [Embeddings](#embeddings)
- [Search](#search)
- [Wiki links](#wiki-links)
- [Maintenance](#maintenance)
- [Model weights cache](#model-weights-cache)
- [Bench & tuning](#bench--tuning)
- [Repository layout](#repository-layout)
- [Development & testing](#development--testing)

## Design principles

The decisions the code obeys:

- **Topics, not essays — in smart-caveman.** One memory = one topic: terse and self-contained,
  close facts one per line; distinct facts split. Drop filler, articles and glue words. A
  coherent topic embeds sharply and edits surgically; grab-bag summaries smear the vector and
  rot. Derived views are computed at query time, not stored.
- **`store ≠ embed`.** The row keeps the full, literal text; one **document** (`key` + title +
  link-stripped body — tags are *filing*, not meaning, and never enter the vector) is embedded.
  The embedding strategy can change without losing what
  was written.
- **A memory is one body of closely related facts**, embedded as one document and matched by
  meaning — which is what makes voting and ranking meaningful.
- **A project is an ordinary memory carrying the `project` tag.** Its fields live in a small body
  record and a `status:<value>` tag: one kind, one embed partition, one history (§7.1).
- **Edges are judged truth, vectors are derived.** `memory_link` is the source-of-truth table of
  undirected judged edges (`memory_relate`/`memory_unrelate`, upsert `links`); `memory_vec` (the
  KNN index) and `encode_queue` (the documents that still owe a vector) are derived and rebuildable
  at any time (the `memory_reembed` tool). The relational store must never lie, so there
  is no FTS index and no tag table to keep in sync.
- **A write does not embed.** It upserts the row and schedules the document — both in one transaction,
  because both are one file — and one background worker indexes it, holding the store lock for a row
  write and *nothing* across the model call. The encoder is the slow part of a write, and it is not
  part of a write (`ENCODE-WORKER.md`).
- **One document kind: `memory`.** A project is a memory tag convention (`project` marker,
  `prj:<key>` membership), not a table or type (SPEC §7.1). Derived indexes (`memory_vec`,
  `memory_link`, `encode_queue`, history) all answer to the same row.
- **Local-first, offline-capable.** `--offline` opens no socket. Weights are data fetched once,
  not code compiled in.
- **Keys, not dumps.** A hit is `key` + `via` — the caller names the extra `fields` it wants
  (`title`, `tags`, `chars`, `distance`) — so a search can never bloat context, and the
  body is always a deliberate `memory_get` away.
- **One binary, no runtime.** No interpreter, no service, no shared library.

## Architecture

```
   clients                                    you
   Cline · TypingMind · any MCP client        doctor · model (ops only)
              │                                        │
              │  MCP over HTTP (or stdio)              │  one shared core
              └───────────────────┬────────────────────┘
                                  ▼
                 Session  —  one writer connection, lazy encoder
                                  ▼
              search  —  one semantic phrase (embed query → KNN)
                                  ▼
                   index::vec  (one document vector per row)
                                  ▼
      SQLite  memory.db  —  the truth:  `memory` (facts; projects are memories with the `project` tag)
      everything else derived & rebuildable:  `memory_vec` · `memory_link`
                                  ▼
      embed::{e5,qwen3}  (candle, in-binary)  —  weights under ~/.ellmephant/models/
```

Read bottom-up: the encoder turns text into vectors; SQLite holds the rows and the derived
index; search embeds a phrase and takes the KNN of the whole store; `Session` is the one shared
core; the CLI and the MCP server are two faces on top of it. Everything above `memory.db` can be
deleted and rebuilt.

Eight layers, one crate — and the two the refactor added are the point: a door may parse, call one
verb and render, but it may not decide who may write, which gate applies, or how a row is shaped. That
law lives in `ops` (above the store) and in `store::rules` (inside it), once, for both doors:

| Layer | Module | Responsibility |
|---|---|---|
| Storage | `db`, `migrations/` | open SQLite, pragmas, schema, `meta` kv |
| Write path | `store`, `store::rules`, `embed`, `index/vec`, `store::encode` | upsert a row: key, tags, links, and a queued document — through two ordered rule lists |
| Project tag | `store::project_memory` | reads `project`-tagged memories and their record body |
| Read path | `search`, `index/vec` | one semantic phrase → KNN over the document vectors |
| Law (one verb, one definition) | `ops` | the gates a write must pass — credit, the store call — once, for both doors |
| Interfaces (the doors) | `mcp`, `http_surface`, `wire` | MCP server (HTTP default, stdio option); the REST surface; the wire shapes. Each door extracts → calls → renders, and holds no law |
| Operations | `cli` | `doctor` + `model` on the one shared core; `store::session` is the façade both doors share |
| Tooling | `model`, `bench` | weights cache, latency + golden-eval measurements |

## Storage model

One SQLite file holds two kinds of thing, and both are truth:

- **`memory`** — memories: one body of closely related facts each, embedded as one document and
  matched by meaning. A project is a memory carrying the `project` tag; member memories carry
  `prj:<key>` (SPEC §7.1). The old separate project tables were folded in by 0076 and dropped
  by 0077.

Everything else is **derived** from those rows and can be rebuilt at any time:

- `memory_vec` — `sqlite-vec` `vec0` KNN index over the document embeddings.
- `memory_link` — judged, undirected edges with a required `why` and provenance (source of truth; delete cascades).

A `meta` table mirrors `dim` / `model` / `instruction` for drift detection at startup. **No truth row
carries encoding state** (★ NO HASH, 2026-10-21): the old per-row `encode_hash` was a stamp describing
a *derived* index, and it produced two silent no-ops — a reset queue that drained embedding nothing,
and a hash claiming "indexed" over a torn index. `encode_queue` now holds the rendered text and its own
settle guard, and "is this a document change?" is answered by comparing the stored title/body, which
is the question an embed actually depends on. `encode_pending` in `stats` is a COUNT over that queue,
not a column on a row. Ids are local; `key` is the stable identity (upsert target and link target).
Dimensions are frozen at `CREATE`; changing the embedder's model, width or instruction triggers a
budgeted re-embed at open (or explicitly via `memory_reembed`), never a silent mix.

Links are judged undirected `memory_link` edges; bodies never author `[[key]]` tokens; there is one key namespace after the project fold.

## Embeddings

The default encoder is multilingual-e5-base on candle: 768 dimensions, **mean pooling** with right
padding, L2-normalised. Queries get `query: ` and documents `passage: `. Qwen3-Embedding-0.6B is
also supported: 1024 dimensions, **last-token pooling** with left padding, queries prefixed with
`Instruct: <task>\nQuery: <q>` and documents embedded bare. Changing model, dimension or instruction
is detected at open and triggers the same budgeted purge/requeue as a projection change, so the
store never mixes vectors from two encoders.

Two implementation notes:

- The Hub stores tensors without candle's `model.` prefix; the mapping is bridged in
  `embed::qwen3`.
- candle's CPU matmul runs through Accelerate, which is **f32-only**, so CPU always runs f32 and
  `--precision` (bf16/f16) only affects `--device metal`.

`[[wiki links]]` are stripped from the embedding projection, so renaming a link target never
invalidates a stored vector.

```sh
# There is no "embed one string" entry point: the encoder is reachable only through `memory_search`
# and `memory_reembed`, which reports the dimension and model id it has just written with.
```

## Search

A search is a **semantic phrase plus optional structured filters**, which **intersect** (a hit
must satisfy every one given). The phrase is embedded (with the query-side instruction prefix)
and the KNN of the whole store is taken, capped by `max_distance` and truncated to `k`;
**with no phrase it is a pure filter** over the store (every matching row, key order, uncapped).
Filters apply *before* the `k` cap, so a result shorter than `k` means the distance ceiling cut
it, not `k`.

There **is** a lexical leg, and it is opt-in: `pattern` matches `key`/`title`/`body` as a substring
(`mode: "literal"`, the default) or a regular expression (`mode: "regex"`), and it intersects with
`query` and the structured filters. The legs are reported separately in the payload (`semantic` and
`lexical`, each in its own order — distance and BM25 respectively) so a caller can tell which leg
answered; `hits` stays as the fused view.

```jsonc
// `memory_search` parameters. Every one is optional but the query — or omit the query entirely
// and the filters stand alone, returning every matching row in key order.
{ "query": "where do the logs live" }                   // semantic, k=5 by default
{ "query": "portainer-notes-gw" }                       // key/tag tokens are in the embedding
{ "query": "backups", "expand": 1 }                     // + linked neighbours
{ "tags": ["k8s", "gotchas"] }                          // phrase-less: AND filter, all rows
{ "min_chars": 1000 }                                  // the fat rows worth a §9 split review
```

Results are ordered by ascending distance. A hit carries no body: the terminal shows
`key`/`title`/`tags`/`distance`; the MCP wire returns **`key` + `via` by default** unless the
caller names extra `fields` (§10 of `SPEC.md`). The read policy is **keys by default, titles and
tags and distances when asked, never dumps**; a body is a `show`/`memory_get` away.

## Wiki links

Links are **judged undirected edges** in `memory_link(a_id, b_id, why, asserted_by, asserted_at)`,
created with `memory_relate(a, b, why)` or `memory_upsert.links: [{key, why}]` and removed with
`memory_unrelate`; search finds links and `--expand` walks them from either side. `why` is one
line (<=120 chars, no newlines, not a generic placeholder) saying how the rows relate; similarity
is candidate recall only, never an edge. Add only at filing from bounded candidates (1-3); unlink
only on triggers, never an open sweep. Edges are by row id, so rename leaves them untouched, merge
remaps both columns, split creates hub/part and sibling edges, delete cascades. Bodies are stored
without active `[[key]]` prose: the write path strips tokens to plain key text (code spans
untouched) whenever a row is written. Migration 0085 converted legacy tokens to edges marked
`legacy [[link]] (unjudged)` and left bodies untouched, so old tokens disappear lazily on the next
update.

## Maintenance

The rows are the source of truth — `memory`; every index on top of them
is rebuildable.

- `reembed` QUEUES: it drops and recreates the vec0 table when the embedder's width changes (the one
  step that cannot be a swap), records `dim`/`model`/`instruction` in `meta`, and enqueues every row
  that owes a vector — rebuilt, moved, or missing from the index — at backfill priority. The worker
  does the rest, so a rebuild is no longer a write outage. This is the deliberate path that the
  frozen-dimension guard in `index::vec::ensure` refuses to take implicitly.
- The **encode worker** is the queue's one consumer: one thread per process, started from `serve`.
  Claim under a short lock, embed with the lock held nowhere, settle under a second short lock, sleep,
  repeat. It is why a write returns in milliseconds and why a rebuild cannot stall one.
- `rename` runs in one transaction and refuses to clobber an existing key.
- **Version retention** is a deliberate keep-N policy: `history_keep` (in `config.toml`, default 3) bounds `memory_version` per key. The sweep runs on open, hourly with the expiry sweep, and through `ellmephant history prune [--keep N]`; it removes retired rows from `history_fts` and compacts that index (`optimize`). `memory_history`, `memory_diff` and `memory_history_search` read the retained window; `memory_stats`/`memory_health`/`doctor` report retained version rows, bytes and word-index rows/bytes. Each key always keeps at least its newest snapshot (the only copy after a delete); the manual `memory_history_erase keep=N` path still enforces per-row write authority and protected leases.

## Model weights cache

Weights are data, fetched into a flat, sha-pinned cache and then used offline (`SPEC.md` §6). The
layout is our own (`~/.ellmephant/models/<owner>--<repo>/<sha>/`, or `$HF_HOME`-style if configured)
rather than `HF_HOME`, so `doctor`, `gc`, and `--model-dir` stay simple. Only the fetch is network
code; `--offline` and `--model-dir DIR` (which implies offline) never open a socket. A corrupt
file is detected via the manifest rather than silently fed into the vectors.

## Bench & tuning

The `bench` integration test measures load/embed/search latency and gates retrieval quality.

```sh
cargo test --test bench                    # latency + recall@k & MRR over tests/golden/
cargo test --test bench -- --nocapture     # print the detail rather than just the verdict
```

The golden file is JSONL, one object per line: `{"query": "…", "expect": ["key", …], "k": 3}`
(blank lines and `#` comments are ignored). It loads the encoder, so it needs warm weights (or
`--offline` against a populated cache). A seed corpus and ≥20 questions live in `tests/golden/`.

## Repository layout

```
src/
├── main.rs            clap dispatch
├── lib.rs             module tree
├── config.rs          paths + config.toml merge     error.rs   thiserror types
├── identity.rs        who is speaking: the one `Caller`, and why a write needs a proven pen
├── names.rs           `Pen` and `Key` as types (the two transpositions that are destructive when wrong)
├── ops.rs             the LAW for the verbs that had drifted: credit, gate, act — once per verb
├── wire/              the MCP wire shapes (`rows_array`, and every `*_to_wire_json`)
├── http.rs            HttpState, the lock watch, health counters
├── http_surface/      the REST door, one module per route family
├── model/             weights cache: resolve, fetch, verify
├── db/                open, pragmas, migrate(), meta key/value
├── embed/             Embedder trait, e5, qwen3, tokenize, projection, the encoder loader
├── store/             rows: add/get, project tag reader, derived indexes (slug, tags, links, shape),
│                      the ordered write rules, and `session` (the façade both doors share)
├── index/             the vec0 (KNN) document-vector table
├── search/            the semantic phrase search over the store
├── cli/               doctor, model (operations only — the doors are the interface)
├── mcp/               MCP server (HTTP default; stdio option), params, transport, tools/ by group
└── bench/             timings, golden eval (recall@k + MRR), sweeps
migrations/            NNNN_*.sql, embedded with include_str!
tests/                 integration tests + tests/golden/{memories,queries.jsonl}
examples/              spikes and throwaway probes
```

## Development & testing

```sh
cargo build                 # or: make build
cargo test --locked         # unit + integration, offline, no model
cargo test --locked --no-default-features   # the store-only build compiles
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all
cargo run -- doctor         # paths, schema version, index status
cargo run --example db_bootstrap
```

CI runs the same checks plus a Docker build. `doctor` (and every command) honours
`ELLMEPHANT_HOME`, so you can exercise a throwaway store without touching `~/.ellmephant`:

```sh
ELLMEPHANT_HOME=/tmp/lp cargo run -- doctor
```

Tests never load weights: the store and search layers inject the deterministic `HashEmbedder`
behind the `Embedder` trait, and the real-model check is `#[ignore]`d (`tests/model.rs`). The
golden eval (`tests/bench.rs`) imports the seed corpus with the same fake embedder and asserts
recall@3 clears the 0.8 gate, so the whole suite runs offline in seconds.
