# Credentials: a pen's secret is a row

A pen proves who it is with `X-Stet-From` (the name) and `X-Stet-Auth` (the secret). Until
2026-10-30 that proof lived in a process variable — `ELLMEPHANT_IDENTITIES`, `name:secret` pairs,
re-read on every call. It is now a table, `pen_credential`, owned by `pen`.

## Why it moved

The old table and the pen registry could disagree, and did:

- `twine` had a `pen` row and no secret — standing, but nothing could prove it.
- `estate` had a row and must never have one: it is the structural root, not a party that acts.
- A **retired** pen kept its secret, because the authentication path never looked at `ceased_at`.
  Retiring a pen removed its rows and its policy, but its credential still opened the door.
- Rotating one secret meant editing a Kubernetes Secret and restarting every consumer.

A credential belongs to a pen, so it belongs in the pen's store: revocable by retirement, replaceable
in place, and countable without parsing a string.

## The table

```sql
CREATE TABLE pen_credential (
    pen_id     INTEGER PRIMARY KEY REFERENCES pen(id) ON DELETE CASCADE,
    hash       TEXT NOT NULL,              -- lowercase hex sha256 of the 32-byte secret
    issued_at  TEXT NOT NULL DEFAULT (datetime('now')),
    issued_by  INTEGER REFERENCES pen(id), -- the minter, or NULL for provisioning / import
    rotated_at TEXT                        -- NULL until the first rotation
);
```

★ **The plaintext is never stored.** `hash` is SHA-256 over a 32-byte random token. Entropy is the
defence, so no password KDF is used: the comparison path is per-request, and argon2 there would be a
denial-of-service surface rather than a security win.

★ **A missing row is an honest state**, not a bug: `estate`, and every name a migration seeded from
history that has stopped writing.

★ **Why not columns on `pen`:** `SELECT * FROM pen` is the obvious debugging query. Auth material must
not ride along into a log line or a paste.

## Issuing and rotating

| verb | who | what it does |
|---|---|---|
| `pen_mint` (MCP) / `POST /pen/mint` | a proven pen | creates a pen UNDER the caller and returns its **secret once** |
| `pen_rotate` (MCP) / `POST /pen/rotate` | self or an ancestor | starts a rotation, returns the **pending** secret once, keeps the old valid |
| `pen_confirm` (MCP) / `POST /pen/confirm` | holder of the pending secret | promotes the pending secret; the old dies on the next call |
| `ellmephant pen mint NAME --parent P` | provisioning | issues a new child secret, from the CLI |
| `ellmephant pen rotate NAME` | provisioning | starts a rotation, prints the pending secret once |
| `ellmephant pen confirm NAME` | provisioning | promotes a pending rotation to active |

Minting is downward only: the parent is the caller, never an argument. A pen may rotate itself or a
descendant — never a peer and never an ancestor, because authority is granted downward.

★ **The minter knows the child's secret until the child rotates.** That is inherent in "whoever
creates a credential sees it". `pen_rotate` is the remedy: after the new secret is persisted the
holder calls `pen_confirm`, which makes the parent's copy dead on the next call. There is no
read-back verb; a lost secret is recovered by rotating again, which supersedes any pending secret and
leaves the active secret valid until the replacement is confirmed.

★ **The root never takes a credential.** `issue` and `rotate` refuse a pen whose `parent_id IS NULL`,
symmetric with `retire`: the root is the structural top of the tree, never a party that acts. The
refusal is a sentence, not a `NULL` that a config happened to omit. The one-shot import follows the
same rule: a name with no pen row is attached **under** the existing root (so it keeps working and
stays retirable), and the root itself is skipped with a warning. There is never a second root.

★ **No cache.** Every authenticated call reads the row, so a rotation or a
retirement takes effect on the very next call.

## Retirement

`pen retire` sets `ceased_at` and deletes the credential row. Authentication joins `pen` and requires
`ceased_at IS NULL`, so even a credential left in a config somewhere stops working at that moment.

## The one-shot import

An existing store keeps working across the upgrade: on open, `ELLMEPHANT_IDENTITIES` is hashed into
`pen_credential` once, and the `meta` marker `identities_imported` is written. Later boots skip it.

★ **The marker is what stops a backdoor.** Without it, every boot would re-create a credential an
ancestor deliberately deleted. If you remove the env var and later set it again, nothing is imported.

The intended end state is that `ELLMEPHANT_IDENTITIES` is deleted from the deployment after one boot.
A fresh store has no credentials; provisioning issues the first one:

```console
$ kubectl -n agent-stet exec deploy/stet-memory -- \
      ellmephant pen rotate James
```

## What stays in the environment

These are seeds into tables, not the authority itself, and are unaffected by this change:

- `ELLMEPHANT_PEN_TREE` → `pen.parent_id` (a seed only; the table wins on disagreement)
- `ELLMEPHANT_LEASERS` → **still env-only.** It gates who may take a lease; the natural next step is
  a column or capability table, not part of this change.

`ELLMEPHANT_SUDOERS` and the sudo/lend model were removed in #444; there is no sudoers table to seed.

## A write requires a proven pen, on both doors

Until #231 the two adapters answered "who is writing" separately, and disagreed. On HTTP a write
with **no** proof, or with a **forged** one, was treated as `anonymous` — `owner NULL`, which since
#119 means any pen may rewrite the row — and the write gate was skipped, because it only ran
`if let Some(caller)`. The MCP door refused both. The same store, two answers.

Now there is one `identity::Caller` per request, and `Caller::pen()` fails on **both** cases:

| what the caller sent | HTTP | MCP |
| --- | --- | --- |
| the pair, and it verifies | write, stamped with the proven pen | same |
| no `X-Stet-From`/`X-Stet-Auth` | **refused** (401) | **refused** |
| a name whose proof is missing or wrong | **refused** (401) | **refused** |

The two cases stay *distinguishable in the message* — a caller who sent a bad proof and one who
sent none need different fixes — but they are one refusal at the gate, because collapsing them is
what created the bug. Reads are unchanged: no proof means an anonymous reader, and anonymous reads
are open (narrow, not refused).

`tests/authority_contract.rs` is the regression: for every write verb, on both doors, `{no proof,
forged, valid}` must produce the same outcome. It is behaviour-level on purpose — the file split in
#50 can move the code underneath without invalidating it.
