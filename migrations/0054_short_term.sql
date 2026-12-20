-- 0054_short_term.sql — the short-term memory queue (soma/ellmephant#390, child #391).
--
-- remember() enqueues one small fact or belief here. An LLM consolidator later files it:
-- it either creates a memory row, rewrites one that already holds the same place, or moves
-- the item to short_term_discard with a reason. No vector and no memory edge is created
-- by this migration; encoding and the consolidator are separate children.

CREATE TABLE IF NOT EXISTS short_term (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    information  TEXT NOT NULL CHECK (length(information) > 0),
    expiration   TEXT,
    created      TEXT NOT NULL DEFAULT (datetime('now')),
    status       TEXT NOT NULL DEFAULT 'pending'
                 CHECK (status IN ('pending', 'grouped', 'filed')),
    group_id     TEXT,
    receipt      TEXT,
    filed_key    TEXT,
    resolved_at  TEXT,
    encoded_at   TEXT
);

CREATE INDEX IF NOT EXISTS short_term_status ON short_term(status, id);
CREATE INDEX IF NOT EXISTS short_term_group ON short_term(group_id);

-- A discarded item is MOVED here, never deleted silently: the weekly read and the
-- relearning counter (a later remember() that matches a discarded item) both read this table.
CREATE TABLE IF NOT EXISTS short_term_discard (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    information   TEXT NOT NULL,
    expiration    TEXT,
    created       TEXT NOT NULL,
    discarded_at  TEXT NOT NULL DEFAULT (datetime('now')),
    reason        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS short_term_discard_at ON short_term_discard(discarded_at);

-- The queue is searchable the instant an item lands: reminiscence must not wait for a
-- vector, so the lexical leg is the first one built here.
CREATE VIRTUAL TABLE IF NOT EXISTS short_term_fts USING fts5(
    information,
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS short_term_fts_ai AFTER INSERT ON short_term BEGIN
    INSERT INTO short_term_fts (rowid, information) VALUES (new.id, new.information);
END;

CREATE TRIGGER IF NOT EXISTS short_term_fts_ad AFTER DELETE ON short_term BEGIN
    DELETE FROM short_term_fts WHERE rowid = old.id;
END;

CREATE TRIGGER IF NOT EXISTS short_term_fts_au AFTER UPDATE OF information ON short_term BEGIN
    DELETE FROM short_term_fts WHERE rowid = old.id;
    INSERT INTO short_term_fts (rowid, information) VALUES (new.id, new.information);
END;
