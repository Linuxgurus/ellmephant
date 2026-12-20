-- 0056_short_term_vec.sql — short-term vectors beside the queue row (soma/ellmephant#394).
--
-- short_term.encoded_at stays the pending/done mark (NULL = not yet encoded). The vector
-- lives in short_term_vec keyed directly by short_term.id, never in short_term itself.
-- The vec0 table's width is a runtime property of the embedder and vec0 DDL cannot run inside
-- a migration transaction, so store::short_term_vec::ensure creates the virtual table
-- idempotently on a bare connection (the same exception as src/index/vec.rs). This migration
-- records the supporting index for the encode drain and oldest-unencoded age queries.

CREATE INDEX IF NOT EXISTS short_term_encoded ON short_term(encoded_at, created);
