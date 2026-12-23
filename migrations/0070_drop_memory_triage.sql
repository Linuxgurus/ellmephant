-- `memory_triage` never had a real consumer (#446). Verdicts are not truth:
-- the table leaves the schema in a forward migration.
DROP TABLE IF EXISTS memory_triage;
