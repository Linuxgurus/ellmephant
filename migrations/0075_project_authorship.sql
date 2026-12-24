DROP TABLE IF EXISTS project_rebuilt;
CREATE TABLE project_rebuilt (
  key             TEXT PRIMARY KEY,
  title           TEXT NOT NULL,
  goal            TEXT NOT NULL DEFAULT '',
  state           TEXT NOT NULL DEFAULT '',
  status          TEXT NOT NULL DEFAULT 'todo',
  owner           TEXT NOT NULL DEFAULT '',
  tags            TEXT NOT NULL DEFAULT '',
  mem_preload     TEXT NOT NULL DEFAULT '',
  created         TEXT NOT NULL DEFAULT (datetime('now')),
  updated         TEXT NOT NULL DEFAULT (datetime('now')),
  start_date      TEXT NOT NULL DEFAULT '',
  end_date        TEXT NOT NULL DEFAULT '',
  asserted_by     TEXT,
  last_written_by TEXT,
  CHECK (status IN ('todo', 'active', 'paused', 'done', 'aborted'))
);
INSERT INTO project_rebuilt (key, title, goal, state, status, owner, tags, mem_preload, created, updated, start_date, end_date)
SELECT key, title, goal, state, status, owner, tags, mem_preload, created, updated, start_date, end_date
  FROM project;
DROP TABLE project;
ALTER TABLE project_rebuilt RENAME TO project;
UPDATE project SET last_written_by = 'unknown' WHERE last_written_by IS NULL;

DROP TRIGGER IF EXISTS project_link_cleanup;
CREATE TRIGGER project_link_cleanup AFTER DELETE ON project
BEGIN
  DELETE FROM project_link WHERE project_key = old.key;
END;

DROP TABLE IF EXISTS history_fts;
CREATE VIRTUAL TABLE history_fts USING fts5(
    body,
    key UNINDEXED,
    n UNINDEXED,
    type UNINDEXED,
    tokenize='unicode61'
);
INSERT INTO history_fts (body, key, n, type)
SELECT CASE WHEN type = 'project' THEN
           trim(coalesce(json_extract(content, '$.title'), '') || ' ' ||
                coalesce(json_extract(content, '$.goal'), '') || ' ' ||
                coalesce(json_extract(content, '$.state'), ''))
       ELSE json_extract(content, '$.body')
       END,
       key, n, type
  FROM memory_version;
