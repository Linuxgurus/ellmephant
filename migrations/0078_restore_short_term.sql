CREATE TABLE IF NOT EXISTS short_term (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    information  TEXT NOT NULL CHECK (length(information) > 0),
    pen          TEXT NOT NULL,
    kind         TEXT NOT NULL DEFAULT 'remember' CHECK (kind IN ('remember', 'forget')),
    target_key   TEXT,
    target_hash  TEXT,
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
    encoded_at   TEXT,
    about        TEXT NOT NULL DEFAULT '',
    facts        TEXT NOT NULL DEFAULT '[]',
    tags         TEXT NOT NULL DEFAULT '[]'
);

CREATE INDEX IF NOT EXISTS short_term_status ON short_term(status, id);
CREATE INDEX IF NOT EXISTS short_term_group ON short_term(group_id);
CREATE INDEX IF NOT EXISTS short_term_pen ON short_term(pen, id);
CREATE INDEX IF NOT EXISTS short_term_encoded ON short_term(encoded_at, created);

CREATE TABLE IF NOT EXISTS short_term_discard (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    information       TEXT NOT NULL CHECK (length(information) > 0),
    pen               TEXT NOT NULL,
    kind              TEXT NOT NULL DEFAULT 'remember' CHECK (kind IN ('remember', 'forget')),
    target_key        TEXT,
    target_hash       TEXT,
    audience          TEXT,
    expiration        TEXT,
    created           TEXT NOT NULL,
    discarded_at      TEXT NOT NULL DEFAULT (datetime('now')),
    reason            TEXT NOT NULL,
    group_id          TEXT,
    receipt           TEXT,
    relearn_count     INTEGER NOT NULL DEFAULT 0,
    last_relearned_at TEXT,
    about             TEXT NOT NULL DEFAULT '',
    facts             TEXT NOT NULL DEFAULT '[]',
    tags              TEXT NOT NULL DEFAULT '[]'
);

CREATE INDEX IF NOT EXISTS short_term_discard_at ON short_term_discard(discarded_at);
CREATE INDEX IF NOT EXISTS short_term_discard_relearn ON short_term_discard(last_relearned_at);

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

CREATE TRIGGER IF NOT EXISTS short_term_discard_fts_au AFTER UPDATE OF information ON short_term_discard BEGIN
    DELETE FROM short_term_discard_fts WHERE rowid = old.id;
    INSERT INTO short_term_discard_fts (rowid, information) VALUES (new.id, new.information);
END;

CREATE TABLE IF NOT EXISTS short_term_refusal (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    pen        TEXT NOT NULL,
    about      TEXT NOT NULL DEFAULT '',
    facts      TEXT NOT NULL DEFAULT '[]',
    size_chars INTEGER NOT NULL,
    reason     TEXT NOT NULL DEFAULT '',
    keep_until TEXT NOT NULL DEFAULT (datetime('now', '+30 days')),
    at         TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS short_term_refusal_at ON short_term_refusal(at);
CREATE INDEX IF NOT EXISTS short_term_refusal_keep_until ON short_term_refusal(keep_until);

CREATE TABLE IF NOT EXISTS short_term_relearn (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    discard_id  INTEGER NOT NULL,
    at          TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS short_term_relearn_at ON short_term_relearn(at, discard_id);
