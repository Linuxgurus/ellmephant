-- 0060_short_term_learn.sql — the learn() door: entity-anchored facts with optional tags
-- (soma/ellmephant#418, child of #390).
--
-- A short-term item is not one anonymous blob any more: `about` names the thing the facts are
-- about (required), `facts` is the JSON array of the asserted facts (one per line/array element),
-- and `tags` is the optional JSON array of writer-supplied tags. `information` stays the derived
-- searchable text (about + facts) so FTS, the vector leg and the weekly report keep one index.
-- Both columns are carried to the discard table so a discarded assertion keeps its subject/tags.

ALTER TABLE short_term ADD COLUMN about TEXT NOT NULL DEFAULT '';
ALTER TABLE short_term ADD COLUMN facts TEXT NOT NULL DEFAULT '[]';
ALTER TABLE short_term ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';

ALTER TABLE short_term_discard ADD COLUMN about TEXT NOT NULL DEFAULT '';
ALTER TABLE short_term_discard ADD COLUMN facts TEXT NOT NULL DEFAULT '[]';
ALTER TABLE short_term_discard ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
