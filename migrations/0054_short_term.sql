-- 0054_short_term.sql — the short-term memory queue (soma/ellmephant#390, child #391).
--
-- remember() enqueues one small fact or belief here. The consolidator (an LLM worker in
-- soma/brain, #390 §1) later files it: it either creates a memory row, rewrites one that
-- already holds the same place, or moves the item to short_term_discard with a reason.
--
-- ★ A DISCARDED ITEM STAYS SEARCHABLE (#391 review, cline 2026-12-20): a discard must be
-- findable by the same search that found it — the weekly read and the relearning counter
-- (#398: a later remember() matching a discarded item) both read short_term_discard by its
-- words. So it gets its own word index.
--
-- ★ IDENTITY, KIND, CLAIM (#390 review §2, cline 2026-12-20): an item carries the PEN that
-- wrote it (attribution of the created row, the owner guard, forget authority),
-- kind (remember | forget), target_key (a forget's resolved target; NULL for remember),
-- audience (the visibility it was given; NULL = the store's default private-to-author rule),
-- and claim state (claimed_at / claimed_by) so two consolidator passes cannot pick one row
-- and a crash leaves a named recovery rule: grouped with no filed_key and claimed_at older
-- than the hold returns to pending.
--
-- ★ ENCODE STATE: `encoded_at` is the pending/done mark (NULL = not yet encoded). The VECTOR
-- has no column here on purpose — its home is #394 (fast encode + the vector table).
-- ★ RECEIPTS: a receipt lives on the row that survived the outcome — short_term.receipt for
-- created/rewritten, short_term_discard.receipt for discarded — so #398/#401 can report a
-- receipt for every item, discarded included.

CREATE TABLE IF NOT EXISTS short_term (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    information  TEXT NOT NULL CHECK (length(information) > 0),
    pen          TEXT NOT NULL,
    kind         TEXT NOT NULL DEFAULT 'remember' CHECK (kind IN ('remember', 'forget')),
    target_key   TEXT,
    audience     TEXT,
    expiration   TEXT,
    created      TEXT NOT NULL DEFAULT (datetime('now')),
    status       TEXT NOT NULL DEFAULT 'pending'
                 CHECK (status IN ('pending', 'grouped', 'filed')),
    claimed_at   TEXT,
    claimed_by   TEXT,
    group_id     TEXT,
    receipt      TEXT,
    filed_key    TEXT,
    resolved_at  TEXT,
    encoded_at   TEXT
);

CREATE INDEX IF NOT EXISTS short_term_status ON short_term(status, id);
CREATE INDEX IF NOT EXISTS short_term_group ON short_term(group_id);
CREATE INDEX IF NOT EXISTS short_term_pen ON short_term(pen, id);

-- A discarded item is MOVED here, never deleted silently: the weekly read and the
-- relearning counter (a later remember() that matches a discarded item) both read this table.
CREATE TABLE IF NOT EXISTS short_term_discard (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    information   TEXT NOT NULL CHECK (length(information) > 0),
    pen           TEXT NOT NULL,
    kind          TEXT NOT NULL DEFAULT 'remember' CHECK (kind IN ('remember', 'forget')),
    target_key    TEXT,
    audience      TEXT,
    expiration    TEXT,
    created       TEXT NOT NULL,
    discarded_at  TEXT NOT NULL DEFAULT (datetime('now')),
    reason        TEXT NOT NULL,
    group_id      TEXT,
    receipt       TEXT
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

-- ★ THE DISCARD TABLE IS SEARCHABLE TOO — same words, same query. A discard is a move, not
-- a disappearing act: the item that was found must still be findable after it is dropped.
CREATE VIRTUAL TABLE IF NOT EXISTS short_term_discard_fts USING fts5(
    information,
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS short_term_discard_fts_ai AFTER INSERT ON short_term_discard BEGIN
    INSERT INTO short_term_discard_fts (rowid, information) VALUES (new.id, new.information);
END;

CREATE TRIGGER IF NOT EXISTS short_term_discard_fts_ad AFTER DELETE ON short_term_discard BEGIN
    DELETE FROM short_term_discard_fts WHERE rowid = old.id;
END;
