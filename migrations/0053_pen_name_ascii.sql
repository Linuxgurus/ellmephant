CREATE TRIGGER IF NOT EXISTS pen_name_ascii_insert
BEFORE INSERT ON pen
WHEN length(CAST(NEW.name AS BLOB)) <> length(NEW.name)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is ASCII-only: case is folded with ASCII rules, so non-ASCII letters are refused');
END;

CREATE TRIGGER IF NOT EXISTS pen_name_ascii_update
BEFORE UPDATE OF name ON pen
WHEN length(CAST(NEW.name AS BLOB)) <> length(NEW.name)
BEGIN
    SELECT RAISE(ABORT, 'a pen name is ASCII-only: case is folded with ASCII rules, so non-ASCII letters are refused');
END;
