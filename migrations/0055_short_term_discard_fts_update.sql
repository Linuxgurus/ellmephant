-- 0055_short_term_discard_fts_update.sql — the missing update trigger on the discard word index.
--
-- 0054 gave short_term_discard_fts insert/delete triggers but no UPDATE OF information trigger
-- (the queue index has one). A discard whose text is corrected would then keep its old words in
-- the index and never gain the new ones. Same shape as short_term_fts_au: delete the old row,
-- insert the new one (cline #402 review, non-blocking nit, 2026-12-20).

CREATE TRIGGER IF NOT EXISTS short_term_discard_fts_au AFTER UPDATE OF information ON short_term_discard BEGIN
    DELETE FROM short_term_discard_fts WHERE rowid = old.id;
    INSERT INTO short_term_discard_fts (rowid, information) VALUES (new.id, new.information);
END;
