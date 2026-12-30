-- #523: memory_link becomes an undirected judged edge (a_id < b_id, why, provenance).
-- The old directed token projection is renamed aside; the Rust migration step (db/migrate.rs)
-- preflights it against the bodies, converts resolved pairs into the new table, leaves bodies
-- untouched (legacy [[key]] tokens are stripped lazily when a row is next updated), then drops
-- memory_link_old.
DROP INDEX IF EXISTS idx_link_to;
DROP INDEX IF EXISTS idx_memory_link_rel;
ALTER TABLE memory_link RENAME TO memory_link_old;
CREATE TABLE memory_link (
  a_id        INTEGER NOT NULL REFERENCES memory(id) ON DELETE CASCADE,
  b_id        INTEGER NOT NULL REFERENCES memory(id) ON DELETE CASCADE,
  why         TEXT NOT NULL,
  asserted_by TEXT NOT NULL,
  asserted_at TEXT NOT NULL,
  PRIMARY KEY (a_id, b_id),
  CHECK (a_id < b_id)
) WITHOUT ROWID;
CREATE INDEX idx_link_b ON memory_link(b_id);
