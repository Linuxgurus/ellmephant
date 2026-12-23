CREATE TABLE pen_new (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    name      TEXT NOT NULL UNIQUE,
    kind      TEXT NOT NULL DEFAULT 'self' CHECK (kind IN ('self', 'finger', 'sentinel')),
    parent_id INTEGER REFERENCES pen(id),
    created   TEXT NOT NULL DEFAULT (datetime('now')),
    ceased_at TEXT,
    frozen_at TEXT,
    frozen_by INTEGER REFERENCES pen(id)
);

INSERT INTO pen_new (id, name, kind, parent_id, created, ceased_at, frozen_at, frozen_by)
SELECT id, name, kind, parent_id, created, ceased_at, frozen_at, frozen_by FROM pen;

DROP TABLE pen;
ALTER TABLE pen_new RENAME TO pen;

CREATE INDEX pen_parent ON pen(parent_id);

CREATE TRIGGER IF NOT EXISTS pen_name_unique_ci_insert
BEFORE INSERT ON pen
WHEN EXISTS (
    SELECT 1 FROM pen WHERE lower(name) = lower(NEW.name) AND name <> NEW.name
)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is unique regardless of case');
END;

CREATE TRIGGER IF NOT EXISTS pen_name_unique_ci_update
BEFORE UPDATE OF name ON pen
WHEN EXISTS (
    SELECT 1 FROM pen WHERE lower(name) = lower(NEW.name) AND id <> NEW.id
)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is unique regardless of case');
END;

CREATE TRIGGER IF NOT EXISTS pen_name_ascii_insert
BEFORE INSERT ON pen
WHEN length(CAST(NEW.name AS BLOB)) <> length(NEW.name)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is ASCII-only: case is folded with ASCII rules, so non-ASCII letters are refused');
END;

CREATE TRIGGER IF NOT EXISTS pen_name_ascii_update
BEFORE UPDATE OF name ON pen
WHEN length(CAST(NEW.name AS BLOB)) <> length(NEW.name)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is ASCII-only: case is folded with ASCII rules, so non-ASCII letters are refused');
END;

INSERT OR IGNORE INTO pen (name, kind, parent_id)
SELECT 'commons', 'sentinel', (SELECT id FROM pen WHERE lower(name) = 'estate');

WITH last_event AS (
    SELECT e.key, e.action
      FROM pen_event e
     WHERE e.id = (
         SELECT MAX(e2.id)
           FROM pen_event e2
          WHERE e2.key = e.key
            AND e2.action IN ('adopt', 'transfer', 'disclaim', 'publish', 'retire', 'delete')
     )
)
UPDATE memory
   SET owner = (SELECT id FROM pen WHERE lower(name) = 'commons')
 WHERE owner IS NULL
   AND key IN (SELECT key FROM last_event WHERE action IN ('disclaim', 'publish'));

UPDATE memory
   SET audience = 'pen:estate'
 WHERE owner IS NULL AND audience = 'public';

INSERT OR REPLACE INTO meta (k, v)
SELECT 'migration.0065.commons_state',
       json_object(
           'rule', 'release-receipt',
           'rule_detail', 'a NULL-owner row with a recorded disclaim or publish receipt becomes owner=commons; every other NULL-owner row stays lost (owner NULL) and a public lost row is quarantined to pen:estate',
           'commons', (SELECT count(*) FROM memory WHERE owner = (SELECT id FROM pen WHERE lower(name) = 'commons')),
           'lost', (SELECT count(*) FROM memory WHERE owner IS NULL),
           'lost_quarantined', (SELECT count(*) FROM memory WHERE owner IS NULL AND audience = 'pen:estate')
       );
