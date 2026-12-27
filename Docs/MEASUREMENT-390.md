# Measuring `learn()` — the week after learn() ships (#401)

This is the baseline and the pass/fail thresholds for the one-week measurement of the
short-term memory queue (`soma/ellmephant#390`). The thresholds are written **before** the
week starts. The reporting schedule lives in soma/brain; the store only exposes the data.

## Setup

1. `learn()` is enabled for all pens; there is no per-pen flag. The writer calls `learn(about, facts, expiration?, tags?, affects?)`: `about` is the entity/place the facts are about, `facts` one or more facts (each ≤250 chars), `tags` optional.
   `memory_upsert` and `memory_append` remain available as the admin/migration path.
2. A lightweight gate runs every **60 seconds**: it calls the read-only `short_term_group_peek`
   (the same grouping as `short_term_group_pull`, without claiming). Only when a group is due does it
   wake the brain's consolidator LLM task; that turn loops `short_term_group_pull` until empty,
   processing every due group with receipts. Prompt, model and budget live in soma/brain — the store
   has no key and no schedule.
3. Record the baseline the day the week starts. Do not edit the thresholds afterwards.

## Baseline to record before the week

From `memory_health` (visible scope for the maintenance/brain reader):

| field | baseline |
|---|---|
| `rows` | |
| `body_chars` | |
| `body_chars_median` / `body_chars_p90` | |
| `rows_over_2k` / `rows_over_4k` / `rows_over_8k` | |
| `versions_per_row_mean` / `versions_per_row_median` | |
| `outbound_link_pct` | |
| `dangling` | |

From the store's short-term report verb (`short_term_report(days, sample_limit)` — `days` 1..365,
default 7; there is no `window` parameter, so record the baseline snapshot when the week starts
on and read the week with `days = 7`):

| field | baseline |
|---|---|
| `refusals.count` / `refusals.by_size_bucket` | |
| `refusals.over_cap_count` / `refusals.over_cap_rate` / `refusals.accepted_count` / `refusals.rate` | |
| `latency.filed_count` / `latency.p50_seconds` / `latency.p90_seconds` | |
| `discard.count` / `discard.by_reason` | |
| `discard.total_relearned` / `discard.relearned_rows` | |
| `queue.pending` / `queue.oldest_pending_age_s` | |

From `memory_stats` (short-term encode queue):

| field | baseline |
|---|---|
| `short_term_pending` / `short_term_oldest_unencoded_age_s` | |

At baseline the short-term queue is empty and `discard.total_relearned` is 0.

## Pass/fail thresholds for the week

The question is **did the store get sharper**, not whether the worker ran. These are the
pre-registered gates:

| dimension | pass | fail signal |
|---|---|---|
| shape: large rows | `rows_over_4k` and `rows_over_8k` do not increase from baseline | either count grows (a new row crosses 4k or 8k, or an existing row grows past it) |
| shape: body size (chars) | `body_chars` growth is explained by new claims, not growth of existing rows | `body_chars_median` / `body_chars_p90` rise materially above baseline |
| shape: versions | `versions_per_row_median` does not rise | rows accumulate versions without new claims |
| links | `outbound_link_pct` does not fall; `dangling` stays 0 | link share falls or dangling appears |
| refusals | refusal rate (`refusals.rate` = `refusals.count` / (`refusals.count` + `refusals.accepted_count`), i.e. refusals / all `learn()` attempts) ≤ 20%; histogram shows a tunable cap boundary | > 20% refused, or 0% refused with cases just under the cap (cap is a no-op or too tight) |
| latency | p50 `learn()` → retrievable ≤ `short_term_hold_secs` + one worker cycle (default hold 3600s; 60s cycle → 3660s); `oldest_pending_age_s` never exceeds hold + two cycles (3720s); `short_term_oldest_unencoded_age_s` stays within one worker cycle | p50 above 3660s, `short_term_oldest_unencoded_age_s` above one cycle, or oldest pending grows for hours (worker not running) |
| relearning | 0 repeated relearns of the same discarded fact in the window; `discard.total_relearned` small relative to `discard.count` | same fact discarded and remembered again twice or more (wrong discard or cap too tight) |
| discard sanity | weekly discard sample has a stated reason per item; decisions look like duplicates/noise/expired, not lost knowledge | discards look like facts the store should have kept |

## Daily readings

Collect one snapshot per day (brain schedule; out of band in the sense that the judge does not
write its own grade):

- `memory_health` — shape and `versions_7d` aggregate.
- `memory_stats` — `short_term_pending` and `short_term_oldest_unencoded_age_s`.
- `short_term_report` — discard table count/sample/reasons, in-window relearning matches
  (`discard.total_relearned` / `relearned_rows`), refusal histogram and rate, latency p50/p90,
  queue summary (pending, oldest pending age, groups of one, discarded).
- receipts: filed rows keep `receipt` in `short_term` and `short_term_list(status = "filed")`
  returns them (`items[].receipt`); discard rows keep `receipt` in `short_term_discard`, but no
  verb lists them in full — `short_term_report` only samples up to `sample_limit` of them in
  `discard.sample[].receipt`, so read the rows (or the DB table) for the full discard set rather
  than trusting a worker self-report.

## Decision after seven days

1. **Tune the cap** from the refusal histogram and the readable refusal sample: if >20% refusals
   cluster just above 250 chars, read `refusals.sample` (each row keeps its `about`, `facts`,
   `reason` for 30 days) and tune the cap or coach writers; if there are no refusals, the cap is
   not constraining anything and stays as a guard.
2. **Keep, fix, or stop** by the gates above. A failed shape gate means the consolidator is
   filing too much per row or rewriting without a new claim; a failed latency gate means the
   worker or hold is wrong; a failed relearning gate means the discard judgement or cap is wrong.
3. **Only then** decide whether `learn()` becomes the only door for other pens. The trial is
   `stet` only until every gate above passes.

---

## #488 replay gate (2026-12-27, read-only, no model calls)

Pre-code gate for #487 v6.5.2. Harness: `cargo run --example replay_487 -- <copy-root> [limit]`
(reads `<copy-root>/memory.db` read-only; the copy was taken from the live `stet-memory` pod on
2026-12-27, schema 80, 2,301 memory rows). Replayed the first 20 filed `remember` short_term items
(ids 1–8, 10, 12–22; live copy now has 22 filed, ids 24–25 post-date the issue).

**Method / limits.** Per-fact vectors do not exist yet, so KNN legs use the stored single row
vector as a blob proxy (top-4 and top-8, distance <= 0.52); semantic support for a shown candidate
is blob-vector distance <= 0.52; candidates are the union of blob-proxy KNN + affects + tag-overlap
expansion, displayed capped at 10; `same_entity=true` only when anchor passes AND semantic support,
top 2 by anchor score among the shown 10. Per-fact vector recall, split/rebalance/merge, and live
`subject_key` hit rate cannot be tested here.

**Subject resolution baseline.** 0/20 exact `subject.key` hits (pre-0081 table absent), 0/20 exact
`memory.key` hits; 20/20 would-mint new keys from legacy `about` slugs. Groups: 20 distinct
normalised `subject_key` buckets. The 3 bin items (16–18) are 3 separate buckets
(`bin-cold-shelf`, `bin-eldest`, `bin-unsung`) and share filed_key
`bin-readers-cold-shelf-eldest-unsung` — they each annotate that row `same_entity=true` and the
shared row is the recorded multi-subject exception. #488 acceptance (e) said "ONE group"; under
the v6.5 hard gate (same normalised subject_key) they are not one group (case/spacing normaliser
check passes: `bin-cold-shelf`).

**Anchor cycling (all 2,301 rows, recall of filed_key / mean candidates):** shared_tokens>=1 19/20
223.6; >=2 17/20 17.3; >=3 15/20 2.5; trigram_key>=0.3 17/20 6.8; >=0.4 15/20 2.1; >=0.5 12/20
1.1; distinctive_tokens(df<=25)>=1 18/20 20.1; >=2 11/20 1.4; distinctive(df<=80)>=1 19/20 65.0;
combined(trigram+0.5*distinctive25)>=0.3 19/20 25.1.

**Candidate-set cycling (two-signal same_entity recall):** shared_tokens>=1 16/20 (misses
19,12,13,21); shared>=2 15/20; shared>=3 13/20; trigram>=0.3 14/20; >=0.4 13/20; >=0.5 11/20;
distinctive(df<=25)>=1 16/20 (misses 12,22,13,21; 29 true candidates); distinctive<=80>=1 16/20;
combined>=0.3 14/20. **No simple bar reaches >=17/20.** Chosen for the report:
`distinctive_tokens(df<=25) >= 1` (best same_entity recall, fewest true candidates).

**Acceptance:** (a) RECALL filed_key in candidate union **20/20**; in top-10 shown **18/20** (misses
13,21). (b) same_entity for filed_key **16/20** at the chosen bar — **FAIL by 1** (expected >=17/20;
misses 12,22,13,21). (c) false positives printed: 29 same_entity=true rows (<=40), read them in the
tool output. (d) flags: item 15 predicted target differs from filed_key (preload row vs projects
row); items 12,13,21 would-create with reason class semantic far/semantic far/anchor low; item 22
anchor low (all its shared tokens are common: df 28–74 > 25; under shared>=1 it passes but item 19
does not). (e) bin items documented above. (f) one cross-subject flag: bin row receives 3
subject_keys (legitimate exception). (g) identity tokens: 19/20 actual filed rows share >=1 anchor
token with the slug; item 13 does not (its old about was not the filing anchor).

**Cause of the one-point shortfall.** Items 12, 13, 21 fail semantic support only because the
blob vector is chunk-averaged: item 12 has no vector hit at all, item 13 ranks 874th (dist 0.604),
item 21 ranks 18th (dist 0.526, just over 0.52). Per-fact vectors are expected to carry them — the
central claim this replay says it cannot test. Item 22 is the anchor-generic case (shared tokens
all above df 25). Recommendation: proceed to #493 with the two-signal bar
`distinctive_tokens(df<=25) >= 1` (or `shared_tokens >= 1`) and treat the 16/20 as the pre-per-fact
baseline to beat after one-row-per-fact vectors exist; no bar/rule change in this replay raises it
to 17 without per-fact vectors.
