-- 0058_short_term_relearning.sql — the relearning counter on discarded short-term items
-- (soma/ellmephant#398): a later remember() matching a discarded item increments the counter
-- and marks when it was last seen; the weekly out-of-band read reports both.

ALTER TABLE short_term_discard ADD COLUMN relearn_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE short_term_discard ADD COLUMN last_relearned_at TEXT;

CREATE INDEX IF NOT EXISTS short_term_discard_relearn ON short_term_discard(last_relearned_at);

CREATE TABLE IF NOT EXISTS short_term_relearn (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    discard_id  INTEGER NOT NULL,
    at          TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS short_term_relearn_at ON short_term_relearn(at, discard_id);
