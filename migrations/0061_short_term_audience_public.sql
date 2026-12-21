-- 0061_short_term_audience_public.sql — learn() now defaults to public audience.
--
-- Before this fix learn() inserted NULL audience, which the visibility rule reads as
-- private-to-author. The consolidator runs as a different pen (stet), so rows written by
-- cline were invisible to the 60s peek gate and stayed pending forever. New rows are
-- written with 'public'; this backfills the rows already queued under the old default.
UPDATE short_term SET audience = 'public' WHERE audience IS NULL;
UPDATE short_term_discard SET audience = 'public' WHERE audience IS NULL;
