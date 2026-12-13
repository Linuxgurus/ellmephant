-- The word index over mail, so `mail_search` can look inside a letter without
-- fetching it. Standalone FTS5 with `rowid` = `mail.seq`; the triggers keep it in
-- step with every insert, pruned delete, and rewrite of the searchable columns.
-- `read` updates are deliberately not watched: the flag is not searchable.
CREATE VIRTUAL TABLE IF NOT EXISTS mail_fts USING fts5(
    subject,
    body,
    sender,
    tokenize='unicode61'
);

INSERT INTO mail_fts (rowid, subject, body, sender)
SELECT seq, subject, body, sender FROM mail;

CREATE TRIGGER IF NOT EXISTS mail_fts_ai AFTER INSERT ON mail BEGIN
    INSERT INTO mail_fts (rowid, subject, body, sender)
    VALUES (new.seq, new.subject, new.body, new.sender);
END;

CREATE TRIGGER IF NOT EXISTS mail_fts_ad AFTER DELETE ON mail BEGIN
    DELETE FROM mail_fts WHERE rowid = old.seq;
END;

CREATE TRIGGER IF NOT EXISTS mail_fts_au AFTER UPDATE OF subject, body, sender ON mail BEGIN
    DELETE FROM mail_fts WHERE rowid = old.seq;
    INSERT INTO mail_fts (rowid, subject, body, sender)
    VALUES (new.seq, new.subject, new.body, new.sender);
END;

-- `mail_index` reads newest-first and `mail_next` scans for the oldest unread, and
-- `unread` counts `read = 0`: the flag belongs in the index between the box and seq.
DROP INDEX IF EXISTS idx_mail_inbox;
CREATE INDEX IF NOT EXISTS idx_mail_inbox ON mail(recipient, read, seq);
