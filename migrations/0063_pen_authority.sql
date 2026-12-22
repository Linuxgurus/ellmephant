ALTER TABLE pen ADD COLUMN frozen_at TEXT;
ALTER TABLE pen ADD COLUMN frozen_by INTEGER REFERENCES pen(id);

CREATE TABLE pen_external_id (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    pen_id    INTEGER NOT NULL REFERENCES pen(id) ON DELETE CASCADE,
    namespace TEXT NOT NULL CHECK (length(trim(namespace)) > 0),
    name      TEXT NOT NULL CHECK (length(trim(name)) > 0),
    declared  TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(namespace, name)
);

CREATE INDEX pen_external_id_pen ON pen_external_id(pen_id);
