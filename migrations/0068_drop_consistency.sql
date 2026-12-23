DROP INDEX IF EXISTS idx_memory_link_rel;
DROP INDEX IF EXISTS idx_memory_recheck_by;
DROP INDEX IF EXISTS idx_project_recheck_by;

ALTER TABLE memory DROP COLUMN recheck_by;
ALTER TABLE project DROP COLUMN recheck_by;
ALTER TABLE memory_link DROP COLUMN asserted_by;
ALTER TABLE memory_link DROP COLUMN asserted_at;
