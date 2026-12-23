CREATE TABLE channel_read (
    pen_id   INTEGER NOT NULL REFERENCES pen(id),
    channel  TEXT NOT NULL REFERENCES channel(key),
    last_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_seq >= 0),
    PRIMARY KEY (pen_id, channel)
);

INSERT INTO channel_read (pen_id, channel, last_seq)
SELECT d.pen_id, m.channel, MAX(d.seq)
  FROM channel_delivery d
  JOIN channel_message m ON m.seq = d.seq
 WHERE d.fetched_at IS NOT NULL
 GROUP BY d.pen_id, m.channel;

DROP TABLE IF EXISTS channel_boundary_event;
DROP TABLE IF EXISTS channel_boundary;
DROP TABLE IF EXISTS channel_delivery;
DROP TABLE IF EXISTS channel_event;
DROP TABLE IF EXISTS channel_member;

ALTER TABLE channel DROP COLUMN members;
ALTER TABLE channel DROP COLUMN gate;
ALTER TABLE channel DROP COLUMN grace_secs;
ALTER TABLE channel DROP COLUMN clock;
ALTER TABLE channel DROP COLUMN misses_to_gate;
ALTER TABLE channel DROP COLUMN lock_max_secs;
ALTER TABLE channel DROP COLUMN keep_secs;
