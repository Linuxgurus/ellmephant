-- The cursor was the instrument that lied: `unread` was a seq delta over a
-- global space, and a reader could ack past a letter it never saw. Read is a
-- flag on the letter now (0045), so the cursor has no reader and no job.
DROP TABLE IF EXISTS mail_cursor;
