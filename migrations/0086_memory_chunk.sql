CREATE TABLE IF NOT EXISTS memory_chunk (
  vector_id   INTEGER PRIMARY KEY,
  memory_id   INTEGER NOT NULL,
  chunk_index INTEGER NOT NULL,
  UNIQUE(memory_id, chunk_index)
);
CREATE INDEX IF NOT EXISTS idx_memory_chunk_memory ON memory_chunk(memory_id);
