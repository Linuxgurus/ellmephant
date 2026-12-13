-- `keep_until`: a writer-declared deadline after which the row is purged, with no
-- version and no tombstone. Nullable and un-backfilled: a memory that never carries
-- one is kept, as before. The read filter is what hides an expired row at the
-- instant; the sweep only reclaims the space.
ALTER TABLE memory ADD COLUMN keep_until TEXT;

CREATE INDEX IF NOT EXISTS idx_memory_keep_until ON memory(keep_until);
