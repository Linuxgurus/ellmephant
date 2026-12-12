-- One owner per spool, so read is a property of the LETTER, not of a reader.
-- `mail_read` flips this on fetching the body; `unread` counts `read = 0`.
ALTER TABLE mail ADD COLUMN read INTEGER NOT NULL DEFAULT 0;
