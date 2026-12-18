-- channel_present: an explicit turn token, distinct from the per-step boundary token, and an
-- append-only ledger of every presentation so a lock's misses can be reconstructed.
ALTER TABLE channel_boundary ADD COLUMN turn_id TEXT;

CREATE TABLE channel_boundary_event (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    pen_id   INTEGER NOT NULL REFERENCES pen(id),
    boundary TEXT,
    turn_id  TEXT,
    counted  INTEGER NOT NULL,
    at       TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX channel_boundary_event_pen ON channel_boundary_event(pen_id, id);
