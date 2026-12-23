INSERT OR IGNORE INTO pen (name, kind, parent_id)
SELECT 'commons', 'self', (SELECT id FROM pen WHERE lower(name) = 'estate');

WITH last_event AS (
    SELECT e.key, e.action
      FROM pen_event e
     WHERE e.id = (
         SELECT MAX(e2.id)
           FROM pen_event e2
          WHERE e2.key = e.key
            AND e2.action IN ('adopt', 'transfer', 'disclaim', 'publish', 'retire', 'delete')
     )
)
UPDATE memory
   SET owner = (SELECT id FROM pen WHERE lower(name) = 'commons')
 WHERE owner IS NULL
   AND key IN (SELECT key FROM last_event WHERE action IN ('disclaim', 'publish'));

UPDATE memory
   SET audience = 'pen:estate'
 WHERE owner IS NULL AND audience = 'public';

INSERT OR REPLACE INTO meta (k, v)
SELECT 'migration.0065.commons_state',
       json_object(
           'rule', 'release-receipt',
           'rule_detail', 'a NULL-owner row with a recorded disclaim or publish receipt becomes owner=commons; every other NULL-owner row stays lost (owner NULL) and a public lost row is quarantined to pen:estate',
           'commons', (SELECT count(*) FROM memory WHERE owner = (SELECT id FROM pen WHERE lower(name) = 'commons')),
           'lost', (SELECT count(*) FROM memory WHERE owner IS NULL),
           'lost_quarantined', (SELECT count(*) FROM memory WHERE owner IS NULL AND audience = 'pen:estate')
       );
