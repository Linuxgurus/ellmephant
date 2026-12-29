-- Drop the subject identity feature: tables, columns, indexes and config seeds.
-- Shipped migrations 0081-0083 stay immutable so existing stores keep their history;
-- this migration removes what they added.

DROP INDEX IF EXISTS memory_subject;
DROP INDEX IF EXISTS short_term_subject;

ALTER TABLE memory DROP COLUMN subject_id;
ALTER TABLE short_term DROP COLUMN subject_id;
ALTER TABLE short_term RENAME COLUMN subject_key TO about;

DROP TABLE subject;

DELETE FROM config
 WHERE key IN (
   'short_term_group_max_distance',
   'short_term_group_bucket_cap',
   'subject_high_match_max_distance',
   'subject_high_match_min_margin',
   'subject_match_enabled'
 );
