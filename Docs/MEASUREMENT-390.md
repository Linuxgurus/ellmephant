> **Retired (#448).** The short-term `learn()` queue, consolidator verbs and measurement tables were removed; this document is kept as the historical #401 measurement record. #450 owns remaining report/health pointers.

# Measuring `learn()` — the week after learn() ships (#401)

This is the baseline and the pass/fail thresholds for the one-week measurement of the
short-term memory queue (`soma/ellmephant#390`). The thresholds are written **before** the
week starts. The reporting schedule lives in soma/brain; the store only exposes the data.

## Setup

1. `learn()` is enabled for all pens; there is no per-pen flag. The writer calls `learn(about, facts, expiration?, tags?)`: `about` is the entity/place the facts are about, `facts` one or more facts (each ≤250 chars), `tags` optional.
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
| latency | p50 `learn()` → retrievable ≤ `short_term_hold_secs` + one worker cycle (default hold 900s; 60s cycle → 960s); `oldest_pending_age_s` never exceeds hold + two cycles (1020s); `short_term_oldest_unencoded_age_s` stays within one worker cycle | p50 above 960s, `short_term_oldest_unencoded_age_s` above one cycle, or oldest pending grows for hours (worker not running) |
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

1. **Tune the cap** from the refusal histogram: if >20% refusals cluster just above 250 chars,
   tune the cap or coach writers; if there are no refusals, the cap is not constraining anything
   and stays as a guard.
2. **Keep, fix, or stop** by the gates above. A failed shape gate means the consolidator is
   filing too much per row or rewriting without a new claim; a failed latency gate means the
   worker or hold is wrong; a failed relearning gate means the discard judgement or cap is wrong.
3. **Only then** decide whether `learn()` becomes the only door for other pens. The trial is
   `stet` only until every gate above passes.
