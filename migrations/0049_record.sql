-- THE OCCURRENCE SHELF, ON THE SAME DOOR AS MEMORIES (soma/ellmephant#342).
-- A memory is a claim; a record is an occurrence or an observation. Records are a buffer:
-- digested by a reader, then pruned; observations expire by `keep_until`. No vector, no
-- memory edge, never returned by memory search.
CREATE TABLE IF NOT EXISTS record (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL DEFAULT (datetime('now')),
    source      TEXT NOT NULL,
    kind        TEXT NOT NULL,
    level       TEXT NOT NULL DEFAULT 'info'
                CHECK (level IN ('debug','info','warn','error','critical')),
    status      TEXT,
    summary     TEXT NOT NULL CHECK (length(summary) <= 500 AND instr(summary, char(10)) = 0),
    detail      TEXT,
    payload     TEXT,
    subject     TEXT,
    trace_id    TEXT,
    actor       TEXT,
    dedupe_key  TEXT,
    promoted_to TEXT,
    observed_at TEXT,
    keep_until  TEXT,
    digested_at TEXT,
    UNIQUE (source, dedupe_key)
);

CREATE INDEX IF NOT EXISTS record_at ON record(at);
CREATE INDEX IF NOT EXISTS record_trace ON record(trace_id, at);
CREATE INDEX IF NOT EXISTS record_source ON record(source, at);
CREATE INDEX IF NOT EXISTS record_subject ON record(source, subject, id);
CREATE INDEX IF NOT EXISTS record_digest ON record(digested_at, id);

CREATE VIRTUAL TABLE IF NOT EXISTS record_fts USING fts5(
    summary,
    detail,
    subject,
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS record_fts_ai AFTER INSERT ON record BEGIN
    INSERT INTO record_fts (rowid, summary, detail, subject)
    VALUES (new.id, new.summary, new.detail, new.subject);
END;

CREATE TRIGGER IF NOT EXISTS record_fts_ad AFTER DELETE ON record BEGIN
    DELETE FROM record_fts WHERE rowid = old.id;
END;

CREATE TRIGGER IF NOT EXISTS record_fts_au AFTER UPDATE OF summary, detail, subject ON record BEGIN
    DELETE FROM record_fts WHERE rowid = old.id;
    INSERT INTO record_fts (rowid, summary, detail, subject)
    VALUES (new.id, new.summary, new.detail, new.subject);
END;
