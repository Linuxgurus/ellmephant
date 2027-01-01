-- #549: chunk vectors are the only memory semantic index; old versions and deleted memories are
-- lexical-only (history_fts), and dupes move to chunk-level distance. Drop the document-level
-- vector tables and their vec0 shadows.
DROP TABLE IF EXISTS document_vec_deleted;
DROP TABLE IF EXISTS document_vec;
