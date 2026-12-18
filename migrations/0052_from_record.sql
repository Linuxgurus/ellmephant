-- `from_record`: the promoter's stamp on a memory — which record shelf row (record.id) this
-- memory was promoted from (#258). A plain column, not a typed edge: record edges would be wiped
-- by `links::reparse` and would dangle when the buffer is pruned; the stamp outlives the record.
ALTER TABLE memory ADD COLUMN from_record INTEGER;

CREATE INDEX memory_from_record ON memory(from_record);
