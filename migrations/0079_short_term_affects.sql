ALTER TABLE short_term ADD COLUMN affects TEXT NOT NULL DEFAULT '[]';
ALTER TABLE short_term_discard ADD COLUMN affects TEXT NOT NULL DEFAULT '[]';
