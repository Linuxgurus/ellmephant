CREATE TABLE IF NOT EXISTS project_link (
  project_key TEXT NOT NULL,
  to_key      TEXT NOT NULL,
  to_type     TEXT NOT NULL DEFAULT 'memory' CHECK (to_type IN ('memory', 'project')),
  rel         TEXT NOT NULL DEFAULT 'see',
  PRIMARY KEY (project_key, to_key, rel)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS idx_project_link_to ON project_link(to_key, to_type);

CREATE TRIGGER IF NOT EXISTS project_link_cleanup AFTER DELETE ON project
BEGIN
  DELETE FROM project_link WHERE project_key = old.key;
END;
