-- #487 v6.5.2 / #489 — subject identity schema.
-- v1 keeps the centroid columns reserved but NOT built/maintained (no write path touches them).

CREATE TABLE subject (
    id        INTEGER PRIMARY KEY,
    key       TEXT NOT NULL UNIQUE,
    embedding BLOB,
    sum_vec   BLOB,
    n         INTEGER,
    created   TEXT NOT NULL DEFAULT (datetime('now')),
    updated   TEXT NOT NULL DEFAULT (datetime('now'))
);

ALTER TABLE memory ADD COLUMN subject_id INTEGER REFERENCES subject(id);
CREATE INDEX memory_subject ON memory(subject_id);

ALTER TABLE short_term ADD COLUMN subject_id INTEGER REFERENCES subject(id);
CREATE INDEX short_term_subject ON short_term(subject_id);

-- Legacy rows keep their phrase values verbatim; short_term_refusal keeps its own `about` column.
ALTER TABLE short_term RENAME COLUMN about TO subject_key;

INSERT OR IGNORE INTO config (key, value, source)
VALUES
    ('short_term_group_max_distance', '0.52',
     'seed 0081 — #487: semantic distance threshold for ordering pending facts within a subject bucket'),
    ('short_term_group_bucket_cap', '40',
     'seed 0081 — #487: pending same-subject bucket cap per group (prompt budget)');
