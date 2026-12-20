-- 0057_short_term_refusal.sql — one row per refused remember (over-cap or whitespace-only),
-- so the cap's refusal rate and size histogram are a query (soma/ellmephant#392).

CREATE TABLE IF NOT EXISTS short_term_refusal (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    pen        TEXT NOT NULL,
    size_chars INTEGER NOT NULL,
    at         TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS short_term_refusal_at ON short_term_refusal(at);
