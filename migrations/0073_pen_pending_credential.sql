CREATE TABLE IF NOT EXISTS pen_pending_credential (
    pen_id    INTEGER PRIMARY KEY REFERENCES pen(id) ON DELETE CASCADE,
    hash      TEXT NOT NULL,
    issued_by INTEGER REFERENCES pen(id),
    issued_at TEXT NOT NULL DEFAULT (datetime('now'))
);
