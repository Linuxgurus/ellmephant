-- `memory_triage`: a READ verdict about a pair of memories, keyed on the hashes of the exact
-- texts it judged. Append-only: a re-read is a new row; the latest row per normalized pair is
-- the standing verdict. Changing either memory's title or body invalidates the hashes by
-- construction, returning the pair to the queue without a sweep. (soma/ellmephant#254, #260)
CREATE TABLE memory_triage (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    at           TEXT NOT NULL DEFAULT (datetime('now')),
    key_a        TEXT NOT NULL,
    key_b        TEXT NOT NULL,
    hash_a       TEXT NOT NULL,
    hash_b       TEXT NOT NULL,
    verdict      TEXT NOT NULL CHECK (verdict IN ('leave','merge','split','delete')),
    note         TEXT,
    asserted_by  TEXT NOT NULL,
    CHECK (key_a < key_b)
);

CREATE INDEX memory_triage_pair ON memory_triage(key_a, key_b, id);
CREATE INDEX memory_triage_at ON memory_triage(at);
