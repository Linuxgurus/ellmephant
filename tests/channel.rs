use ellmephant::db;
use ellmephant::names::{ChannelKey, Pen};
use ellmephant::store::channel;
use rusqlite::{Connection, params};

mod common;
use common::temp_store;

fn store() -> (tempfile::TempDir, Connection) {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    seed(&conn, "estate", None);
    seed(&conn, "james", Some("estate"));
    seed(&conn, "stet", Some("james"));
    seed(&conn, "cline", Some("james"));
    (dir, conn)
}

fn seed(conn: &Connection, name: &str, parent: Option<&str>) {
    conn.execute(
        "INSERT OR IGNORE INTO pen (name, kind, parent_id)
         VALUES (?1, 'self', (SELECT id FROM pen WHERE name = ?2))",
        params![name, parent],
    )
    .expect("seed pen");
}

fn send(conn: &Connection, pen: &str, channel: &str, body: &str) -> channel::Message {
    channel::send(
        conn,
        &Pen::new(pen).unwrap(),
        &ChannelKey::new(channel).unwrap(),
        body,
        None,
    )
    .expect("send")
}

#[test]
fn send_stores_a_message_and_history_reads_it() {
    let (_dir, conn) = store();
    let m = send(&conn, "james", "general", "roll in five");
    assert!(m.seq > 0);
    assert_eq!(m.pen, "james");
    assert_eq!(m.channel, "general");
    assert_eq!(m.body, "roll in five");

    let log = channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        50,
    )
    .expect("history");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].seq, m.seq);
    assert_eq!(log[0].body, "roll in five");
    assert_eq!(log[0].pen, "james");
}

#[test]
fn send_refuses_bad_input_and_cross_channel_replies() {
    let (_dir, conn) = store();
    let err = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "   ",
        None,
    )
    .expect_err("empty body");
    assert!(err.to_string().contains("body"), "{err}");

    let err = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("no-such-room").unwrap(),
        "hello",
        None,
    )
    .expect_err("missing room");
    assert!(err.to_string().contains("channel"), "{err}");

    let err = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "reply to nothing",
        Some(9999),
    )
    .expect_err("missing parent");
    assert!(err.to_string().contains("exist"), "{err}");

    let root = send(&conn, "james", "general", "root");
    let err = channel::send(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("changes").unwrap(),
        "cross",
        Some(root.seq),
    )
    .expect_err("cross-channel reply");
    assert!(err.to_string().contains("changes"), "{err}");

    let ok = channel::send(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "re",
        Some(root.seq),
    )
    .expect("same-channel reply");
    assert_eq!(ok.reply_to, Some(root.seq));
}

#[test]
fn reading_history_advances_the_read_position_and_clears_unread() {
    let (_dir, conn) = store();
    let one = send(&conn, "james", "general", "one");
    let two = send(&conn, "james", "general", "two");
    send(&conn, "james", "changes", "merged");

    let count_read: i64 = conn
        .query_row("SELECT COUNT(*) FROM channel_read", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count_read, 0, "sending writes no read position");

    let before = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(before.len(), 2);
    let general = before
        .iter()
        .find(|u| u.channel == "general")
        .expect("general unread");
    assert_eq!(general.count, 2);
    assert_eq!(general.oldest_seq, one.seq);
    assert_eq!(general.latest_seq, two.seq);

    channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        50,
    )
    .expect("read general");
    let after = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].channel, "changes");
    assert_eq!(after[0].count, 1);

    channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("changes").unwrap(),
        0,
        50,
    )
    .expect("read changes");
    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty()
    );
}

#[test]
fn re_reading_older_messages_never_moves_the_position_backwards() {
    let (_dir, conn) = store();
    let first = send(&conn, "james", "general", "one");
    let second = send(&conn, "james", "general", "two");
    channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        50,
    )
    .expect("read all");
    let older = channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        1,
    )
    .expect("read one old row");
    assert_eq!(older.len(), 1);
    assert_eq!(older[0].seq, first.seq);

    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty(),
        "the newer message stays read after an older page: {}",
        second.seq
    );
}

#[test]
fn a_limited_history_page_only_clears_what_it_returned() {
    let (_dir, conn) = store();
    let one = send(&conn, "james", "general", "one");
    let two = send(&conn, "james", "general", "two");
    let three = send(&conn, "james", "general", "three");

    let page = channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        2,
    )
    .expect("page");
    assert_eq!(page.len(), 2);
    assert_eq!((page[0].seq, page[1].seq), (one.seq, two.seq));

    let remaining = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].count, 1);
    assert_eq!(remaining[0].oldest_seq, three.seq);
    assert_eq!(remaining[0].latest_seq, three.seq);

    channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        remaining[0].oldest_seq - 1,
        50,
    )
    .expect("read rest");
    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty()
    );
}

#[test]
fn a_pen_is_not_behind_on_its_own_words() {
    let (_dir, conn) = store();
    send(&conn, "james", "general", "mine");
    let unread = channel::unread(&conn, &Pen::new("james").unwrap()).expect("unread");
    assert!(unread.is_empty(), "{unread:?}");
    let other = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].count, 1);
}

#[test]
fn since_and_head_follow_other_pens_messages_without_moving_the_read_position() {
    let (_dir, conn) = store();
    let one = send(&conn, "james", "general", "one");
    let two = send(&conn, "james", "general", "two");
    let own = send(&conn, "cline", "general", "mine");

    let head = channel::head(&conn, &Pen::new("cline").unwrap()).expect("head");
    assert_eq!(head, two.seq, "head is the newest message from another pen");
    assert_ne!(head, own.seq);

    let after_one = channel::since(&conn, &Pen::new("cline").unwrap(), one.seq, 50).expect("since");
    assert_eq!(after_one.len(), 1);
    assert_eq!(after_one[0].seq, two.seq);
    assert!(
        channel::since(&conn, &Pen::new("cline").unwrap(), head, 50)
            .expect("since")
            .is_empty()
    );
    assert_eq!(
        channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread")[0].count,
        2,
        "waiting or tailing moves no read position"
    );
    assert_eq!(
        channel::head(&conn, &Pen::new("cline").unwrap()).expect("head"),
        two.seq,
        "the sender's own message does not move its head past what others said"
    );
}

#[test]
fn history_matches_channel_case_insensitively_and_updates_the_canonical_room() {
    let (_dir, conn) = store();
    send(&conn, "james", "general", "hello");
    let log = channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("GENERAL").unwrap(),
        0,
        50,
    )
    .expect("history");
    assert_eq!(log.len(), 1);
    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty()
    );
}

#[test]
fn any_pen_can_create_a_room_once() {
    let (_dir, conn) = store();
    let made = channel::create(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("builds").unwrap(),
        "Build notices",
    )
    .expect("create");
    assert_eq!(made.key, "builds");
    assert_eq!(made.title, "Build notices");

    let err = channel::create(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("BUILDS").unwrap(),
        "Again",
    )
    .expect_err("duplicate");
    assert!(err.to_string().contains("already exists"), "{err}");

    let err = channel::create(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("empty-title").unwrap(),
        "  ",
    )
    .expect_err("title required");
    assert!(err.to_string().contains("needs a title"), "{err}");

    let err = ChannelKey::new("Bad Key!").expect_err("malformed key");
    assert!(err.to_string().contains("not a channel key"), "{err}");

    send(&conn, "cline", "builds", "green");
    let channels = channel::channels(&conn).expect("channels");
    assert!(
        channels
            .iter()
            .any(|c| c.key == "builds" && c.title == "Build notices")
    );
}

#[test]
fn a_pruned_row_stays_in_the_log_with_its_marker() {
    let (_dir, conn) = store();
    let m = send(&conn, "james", "general", "the cluster is on fire");
    conn.execute(
        "UPDATE channel_message SET body = '', pruned_at = datetime('now') WHERE seq = ?1",
        [m.seq],
    )
    .expect("age");
    let unread = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].count, 1, "pruning text does not erase the row");
    let log = channel::history(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        50,
    )
    .expect("history");
    assert_eq!(log.len(), 1);
    assert!(log[0].body.is_empty());
    assert!(log[0].pruned_at.is_some());
    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty()
    );
}

#[test]
fn history_requires_a_known_pen() {
    let (_dir, conn) = store();
    let err = channel::history(
        &conn,
        &Pen::new("nobody").unwrap(),
        &ChannelKey::new("general").unwrap(),
        0,
        50,
    )
    .expect_err("unknown pen");
    assert!(err.to_string().contains("no pen"), "{err}");
}

#[path = "channel_contract.rs"]
mod channel_contract;
#[path = "channel_stream.rs"]
mod channel_stream;
#[path = "mail.rs"]
mod mail;
#[path = "mail_contract.rs"]
mod mail_contract;
