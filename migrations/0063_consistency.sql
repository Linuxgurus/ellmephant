ALTER TABLE memory ADD COLUMN recheck_by TEXT;
ALTER TABLE project ADD COLUMN recheck_by TEXT;

ALTER TABLE memory_link ADD COLUMN asserted_by TEXT NOT NULL DEFAULT 'anonymous';
ALTER TABLE memory_link ADD COLUMN asserted_at TEXT;

CREATE INDEX idx_memory_recheck_by ON memory(recheck_by);
CREATE INDEX idx_project_recheck_by ON project(recheck_by);
CREATE INDEX idx_memory_link_rel ON memory_link(rel);
