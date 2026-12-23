use ellmephant::db;
use ellmephant::names::{ChannelKey, Pen};
use ellmephant::store::channel::{self, Class};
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

fn set_policy(
    conn: &Connection,
    key: &str,
    gate: &str,
    grace: i64,
    clock: &str,
    misses_to_gate: i64,
    lock_max_secs: i64,
) {
    conn.execute(
        "UPDATE channel
            SET gate = ?2, grace_secs = ?3, clock = ?4,
                misses_to_gate = ?5, lock_max_secs = ?6
          WHERE key = ?1",
        params![key, gate, grace, clock, misses_to_gate, lock_max_secs],
    )
    .expect("set policy");
}

fn delivered(conn: &Connection, seq: i64, pen: &str) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT d.presented_at, d.fetched_at
           FROM channel_delivery d JOIN pen p ON p.id = d.pen_id
          WHERE d.seq = ?1 AND p.name = ?2",
        params![seq, pen],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .expect("delivery row")
}

fn was_told(conn: &Connection, seq: i64, pen: &str) -> bool {
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM channel_delivery d JOIN pen p ON p.id = d.pen_id
              WHERE d.seq = ?1 AND p.name = ?2",
            params![seq, pen],
            |r| r.get(0),
        )
        .expect("count");
    n > 0
}

fn backdate_presentation(conn: &Connection, seq: i64, pen: &str, minutes: i64) {
    conn.execute(
        "UPDATE channel_delivery
            SET presented_at = datetime('now', ?3)
          WHERE seq = ?1 AND pen_id = (SELECT id FROM pen WHERE name = ?2)",
        params![seq, pen, format!("-{minutes} minutes")],
    )
    .expect("backdate");
}

#[test]
fn a_message_is_told_to_every_member_except_its_sender() {
    let (_dir, conn) = store();
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "roll in five",
        None,
    )
    .expect("send");

    assert_eq!(m.pen, "james");
    delivered(&conn, m.seq, "stet");
    delivered(&conn, m.seq, "cline");

    assert!(
        !was_told(&conn, m.seq, "james"),
        "a pen is not behind on its own words"
    );
    assert!(
        !was_told(&conn, m.seq, "estate"),
        "estate cannot authenticate to read"
    );
}

#[test]
fn fetch_delivers_once_and_history_still_reads() {
    let (_dir, conn) = store();
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "one",
        None,
    )
    .expect("send");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "two",
        None,
    )
    .expect("send");

    let inbox = channel::fetch(&conn, &Pen::new("cline").unwrap(), None, 50).expect("fetch");
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0].body, "one");

    let again = channel::fetch(&conn, &Pen::new("cline").unwrap(), None, 50).expect("fetch again");
    assert!(again.is_empty(), "fetching is listening; it happens once");

    let log =
        channel::history(&conn, &ChannelKey::new("general").unwrap(), 0, 50).expect("history");
    assert_eq!(log.len(), 2, "history is the log, and is always readable");
}

#[test]
fn a_reply_must_belong_to_the_same_channel() {
    let (_dir, conn) = store();
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "root",
        None,
    )
    .expect("send");

    let ok = channel::send(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "re",
        Some(m.seq),
    )
    .expect("reply");
    assert_eq!(ok.reply_to, Some(m.seq));

    let err = channel::send(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("changes").unwrap(),
        "cross",
        Some(m.seq),
    )
    .expect_err("refused");
    assert!(err.to_string().contains("not #changes"), "{err}");
}

#[test]
fn an_open_channel_can_be_left_and_that_is_the_only_way_out() {
    let (_dir, conn) = store();
    channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
    )
    .expect("leave");
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "anyone?",
        None,
    )
    .expect("send");

    assert!(!was_told(&conn, m.seq, "cline"), "opted out");
    assert!(was_told(&conn, m.seq, "stet"), "still in by default");

    channel::join(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("general").unwrap(),
    )
    .expect("rejoin");
    let m2 = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "back?",
        None,
    )
    .expect("send");
    assert!(was_told(&conn, m2.seq, "cline"));
}

#[test]
fn a_list_channel_reaches_only_its_members() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "internal",
        None,
    )
    .expect("send");

    assert!(was_told(&conn, m.seq, "cline"));
    assert!(!was_told(&conn, m.seq, "stet"), "not invited, not told");
}

#[test]
fn joining_the_ops_team_joins_emergency() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");

    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
        "cluster down",
        None,
    )
    .expect("send");
    assert!(
        was_told(&conn, m.seq, "cline"),
        "ops membership implies the incident room"
    );
}

#[test]
fn leaving_emergency_while_on_the_team_is_refused() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");

    let err = channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
    )
    .expect_err("refused");
    assert!(err.to_string().contains("ops_team"), "{err}");

    channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("leave the team");
    channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
    )
    .expect("now it is allowed");
}

#[test]
fn leaving_emergency_is_refused_while_ops_team_is_open() {
    let (_dir, conn) = store();
    conn.execute(
        "UPDATE channel SET members = 'open' WHERE key = 'ops_team'",
        [],
    )
    .expect("flip ops_team to open");

    let err = channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
    )
    .expect_err("refused");
    assert!(err.to_string().contains("ops_team"), "{err}");

    let err = channel::leave(
        &conn,
        &Pen::new("CLINE").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
    )
    .expect_err("case-insensitive pen");
    assert!(err.to_string().contains("ops_team"), "{err}");
}

#[test]
fn being_asleep_is_not_ignoring() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 1, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "we are rolling",
        None,
    )
    .expect("send");

    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect("no turn has begun; not a breach");
    assert!(
        channel::breach(&conn, &Pen::new("cline").unwrap())
            .expect("breach")
            .is_none()
    );
}

#[test]
fn one_missed_boundary_is_not_a_pattern() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 2, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "we are rolling",
        None,
    )
    .expect("send");

    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("first boundary");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect("a message that arrived mid-turn is not a crime");
}

#[test]
fn two_missed_boundaries_lock_the_record_and_not_the_conversation() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 2, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "we are rolling",
        None,
    )
    .expect("send");

    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("first");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("second");

    let b = channel::breach(&conn, &Pen::new("cline").unwrap())
        .expect("breach")
        .expect("a breach");
    assert_eq!(b.channel, "ops_team");
    assert_eq!(b.misses, 2);

    let err = channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect_err("record is gated");
    assert!(err.to_string().contains("#ops_team"), "{err}");
    assert!(err.to_string().contains("has not been fetched"), "{err}");
}

#[test]
fn an_emergency_locks_after_a_single_boundary() {
    let (_dir, conn) = store();
    set_policy(&conn, "emergency", "all", 0, "delivery", 1, 0);
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
        "cluster down in five",
        None,
    )
    .expect("send");

    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record).expect_err("record gated");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Acting).expect_err("acting gated too");
}

#[test]
fn listening_clears_the_gate() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 1, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "heads up",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("present");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect_err("gated before the fetch");

    let got = channel::fetch(
        &conn,
        &Pen::new("cline").unwrap(),
        Some(&ChannelKey::new("ops_team").unwrap()),
        50,
    )
    .expect("fetch");
    assert_eq!(got.len(), 1);
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record).expect("fetched, so allowed");
}

#[test]
fn a_send_clock_judges_from_the_message_not_the_boundary() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "send", 1, 0);
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "immediate",
        None,
    )
    .expect("send");
    conn.execute(
        "UPDATE channel_delivery SET available_at = datetime('now', '-10 minutes') WHERE seq = ?1",
        params![m.seq],
    )
    .expect("backdate");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");

    let b = channel::breach(&conn, &Pen::new("cline").unwrap())
        .expect("breach")
        .expect("breach");
    assert_eq!(b.seq, m.seq);
    assert!(
        b.age_secs >= 600,
        "the clock must start at available_at, got {}",
        b.age_secs
    );
}

#[test]
fn an_old_message_still_locks_when_the_opportunity_is_new() {
    let (_dir, conn) = store();
    set_policy(&conn, "emergency", "all", 0, "send", 1, 60);
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
        "incident at 02:00",
        None,
    )
    .expect("send");
    conn.execute(
        "UPDATE channel_delivery SET available_at = datetime('now', '-60 minutes') WHERE seq = ?1",
        params![m.seq],
    )
    .expect("backdate");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");

    let b = channel::breach(&conn, &Pen::new("cline").unwrap())
        .expect("breach")
        .expect("breach");
    assert!(b.age_secs >= 3600, "the message is old");
    assert!(b.lock_age_secs < 60, "the lock is new: {}", b.lock_age_secs);
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect_err("a fresh opportunity locks");
}

#[test]
fn a_lock_expires_and_says_so() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 1, 60);
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "an hour ago",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record).expect_err("locked");

    backdate_presentation(&conn, m.seq, "cline", 2);
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect("expired locks release");
}

#[test]
fn the_default_channels_never_gate() {
    for channel_name in ["changes", "general"] {
        let (_dir, conn) = store();
        channel::send(
            &conn,
            &Pen::new("james").unwrap(),
            &ChannelKey::new(channel_name).unwrap(),
            "chatter",
            None,
        )
        .expect("send");
        channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("present");
        channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("present again");

        assert!(
            channel::breach(&conn, &Pen::new("cline").unwrap())
                .expect("breach")
                .is_none(),
            "{channel_name} breached"
        );
        channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
            .unwrap_or_else(|e| panic!("{channel_name} gated: {e}"));
    }
}

#[test]
fn writes_does_not_stop_acting_but_all_does() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 1, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "notice",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("present");

    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Acting)
        .expect("writes leaves acting alone");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect_err("writes gates the record");

    conn.execute("UPDATE channel SET gate = 'all' WHERE key = 'ops_team'", [])
        .expect("raise gate");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Acting)
        .expect_err("all stops acting too");
}

#[test]
fn the_gate_follows_the_pen_the_effect_lands_on() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::join(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("join");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    set_policy(&conn, "ops_team", "writes", 0, "delivery", 1, 0);
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::send(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "roll",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("present");

    channel::gate(&conn, &Pen::new("stet").unwrap(), Class::Record)
        .expect("the sender is not behind");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record).expect_err("cline is behind");
}

#[test]
fn unread_counts_what_was_told_and_only_fetching_clears_it() {
    let (_dir, conn) = store();
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "one",
        None,
    )
    .expect("send");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "two",
        None,
    )
    .expect("send");

    let before = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].channel, "general");
    assert_eq!(before[0].count, 2);
    assert_eq!(
        before[0].oldest_seq + 1,
        before[0].latest_seq,
        "the range names the oldest and newest unread message"
    );

    channel::history(&conn, &ChannelKey::new("general").unwrap(), 0, 50).expect("history");
    let after_history = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(
        after_history[0].count, 2,
        "reading the log is not listening: only fetch moves a receipt"
    );

    channel::fetch(&conn, &Pen::new("cline").unwrap(), None, 50).expect("fetch");
    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .is_empty(),
        "fetching is listening, so the count empties"
    );

    assert!(
        !channel::unread(&conn, &Pen::new("james").unwrap())
            .expect("unread")
            .iter()
            .any(|u| u.channel == "general"),
        "a pen is not behind on its own words"
    );
}

#[test]
fn since_returns_what_arrived_after_a_cursor_without_moving_a_receipt() {
    let (_dir, conn) = store();
    let one = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "one",
        None,
    )
    .expect("send");
    let two = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "two",
        None,
    )
    .expect("send");

    let after_one = channel::since(&conn, &Pen::new("cline").unwrap(), one.seq, 50).expect("since");
    assert_eq!(after_one.len(), 1, "only what arrived after the cursor");
    assert_eq!(after_one[0].seq, two.seq);

    let none = channel::since(&conn, &Pen::new("cline").unwrap(), two.seq, 50).expect("since");
    assert!(none.is_empty(), "nothing after the head");

    let still_unread = channel::unread(&conn, &Pen::new("cline").unwrap()).expect("unread");
    assert_eq!(still_unread[0].count, 2);
}

#[test]
fn the_roster_is_effective_membership_not_override_rows() {
    let (_dir, conn) = store();
    let open = channel::members(&conn, &ChannelKey::new("general").unwrap()).expect("members");
    let names: Vec<&str> = open.iter().map(|m| m.pen.as_str()).collect();
    assert!(
        names.contains(&"stet") && names.contains(&"cline"),
        "{names:?}"
    );
    assert!(!names.contains(&"estate"), "estate is never a member");
    assert!(open.iter().all(|m| m.state == "in"));

    channel::leave(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("general").unwrap(),
    )
    .expect("leave");
    let after = channel::members(&conn, &ChannelKey::new("general").unwrap()).expect("members");
    assert!(
        !after.iter().any(|m| m.pen == "stet"),
        "leaving an open channel removes the pen from its roster"
    );

    let empty = channel::members(&conn, &ChannelKey::new("ops_team").unwrap()).expect("members");
    assert!(empty.is_empty(), "nobody is on the team until invited");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    let team = channel::members(&conn, &ChannelKey::new("ops_team").unwrap()).expect("members");
    assert_eq!(team.len(), 1);
    assert!(team[0].explicit, "a list member is always explicit");
    assert!(
        channel::members(&conn, &ChannelKey::new("emergency").unwrap())
            .expect("members")
            .iter()
            .any(|m| m.pen == "cline"),
        "joining the team joins emergency: a team that runs the cluster must be reachable"
    );
}

#[test]
fn a_locked_channel_needs_a_keeper_and_the_change_is_a_row() {
    let (_dir, conn) = store();

    let made = channel::create(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("builds").unwrap(),
        "Build notices",
        "open",
        "none",
    )
    .expect("an open channel costs nobody anything");
    assert_eq!(made.gate, "none");

    let refused = channel::create(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("quiet").unwrap(),
        "Quiet",
        "list",
        "writes",
    )
    .expect_err("a lock needs a name on it");
    let msg = refused.to_string();
    assert!(msg.contains("estate") && msg.contains("james"), "{msg}");

    channel::create(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("quiet").unwrap(),
        "Quiet",
        "list",
        "writes",
    )
    .expect("james may lock");
    let events = channel::events(&conn, &ChannelKey::new("quiet").unwrap()).expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].action, "create");
    assert_eq!(events[0].pen.as_deref(), Some("james"));

    channel::set_gate(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("quiet").unwrap(),
        "all",
    )
    .expect("re-gate");
    let events = channel::events(&conn, &ChannelKey::new("quiet").unwrap()).expect("events");
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].action, "gate");
    assert_eq!(events[1].was.as_deref(), Some("writes"));
    assert_eq!(events[1].now.as_deref(), Some("all"));

    let err = channel::set_gate(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("quiet").unwrap(),
        "none",
    )
    .expect_err("no keeper, no gate");
    assert!(err.to_string().contains("refused"), "{err}");

    assert!(
        channel::create(
            &conn,
            &Pen::new("james").unwrap(),
            &ChannelKey::new("quiet").unwrap(),
            "Again",
            "open",
            "none"
        )
        .is_err()
    );
    assert!(
        ChannelKey::new("Bad Key!").is_err(),
        "a malformed channel key is refused at the type boundary"
    );
}

#[test]
fn pruning_expires_the_text_and_keeps_the_receipt() {
    let (_dir, conn) = store();
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "the cluster is on fire",
        None,
    )
    .expect("send");
    conn.execute(
        "UPDATE channel_message SET created = datetime('now','-2 hours') WHERE seq = ?1",
        [m.seq],
    )
    .expect("age");
    channel::set_retention(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        3600,
    )
    .expect("retention");

    let pruned = channel::prune(&conn, None, None).expect("prune");
    assert!(
        pruned
            .iter()
            .any(|p| p.channel == "general" && p.emptied == 1),
        "{pruned:?}"
    );

    let (body, pruned_at): (String, Option<String>) = conn
        .query_row(
            "SELECT body, pruned_at FROM channel_message WHERE seq = ?1",
            [m.seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row survives");
    assert!(body.is_empty(), "the TEXT is gone");
    assert!(pruned_at.is_some(), "and it says so");

    assert!(
        channel::unread(&conn, &Pen::new("cline").unwrap())
            .expect("unread")
            .iter()
            .any(|u| u.channel == "general" && u.count == 1),
        "pruning text must not erase the delivery"
    );
    assert_eq!(
        channel::history(&conn, &ChannelKey::new("general").unwrap(), 0, 50)
            .expect("history")
            .len(),
        1,
        "the log line stays; only its body is empty"
    );

    let kept = channel::create(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("keepme").unwrap(),
        "Keep",
        "open",
        "none",
    )
    .expect("create");
    assert_eq!(kept.keep_secs, 0);
    assert!(
        channel::set_retention(
            &conn,
            &Pen::new("stet").unwrap(),
            &ChannelKey::new("keepme").unwrap(),
            60
        )
        .is_err()
    );
}

#[test]
fn a_non_member_cannot_speak_in_an_invite_only_channel() {
    let (_dir, conn) = store();
    let err = channel::send(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "let me in",
        None,
    )
    .expect_err("an outsider may not post into an incident channel");
    assert!(err.to_string().contains("not a member"), "{err}");

    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("stet").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "now I am here",
        None,
    )
    .expect("member may speak");
}

#[test]
fn a_pen_cannot_add_itself_to_a_list_channel() {
    let (_dir, conn) = store();
    let err = channel::join(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect_err("invite-only means invited");
    assert!(err.to_string().contains("invite-only"), "{err}");

    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("keeper invites");
    assert!(
        channel::members(&conn, &ChannelKey::new("ops_team").unwrap())
            .expect("members")
            .iter()
            .any(|m| m.pen == "cline")
    );
}

#[test]
fn one_boundary_named_twice_is_one_miss() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "news",
        None,
    )
    .expect("send");

    channel::present(&conn, &Pen::new("cline").unwrap(), Some("task-7")).expect("boundary");
    channel::present(&conn, &Pen::new("cline").unwrap(), Some("task-7"))
        .expect("the same boundary again");
    let misses: i64 = conn
        .query_row(
            "SELECT misses FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')
                AND seq = (SELECT MAX(seq) FROM channel_message WHERE channel='ops_team')",
            [],
            |r| r.get(0),
        )
        .expect("delivery row");
    assert_eq!(misses, 1, "one boundary, however many times it is named");

    channel::present(&conn, &Pen::new("cline").unwrap(), Some("task-8")).expect("next boundary");
}

#[test]
fn an_expired_lock_is_recorded_as_a_row() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("emergency").unwrap(),
        "down",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");
    conn.execute(
        "UPDATE channel_delivery SET presented_at = datetime('now','-2 hours')
          WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
        [],
    )
    .expect("age");
    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record)
        .expect("an expired lock releases");
    let (misses, presented): (i64, Option<String>) = conn
        .query_row(
            "SELECT misses, presented_at FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("delivery");
    assert_eq!(misses, 0, "a release clears the opportunity");
    assert!(
        presented.is_none(),
        "and the clock stops, or it expires again"
    );

    channel::gate(&conn, &Pen::new("cline").unwrap(), Class::Record).expect("still open");
    let expiries = channel::events(&conn, &ChannelKey::new("emergency").unwrap())
        .expect("events")
        .into_iter()
        .filter(|e| e.action == "expiry")
        .count();
    assert_eq!(expiries, 1, "one release, one row");
}

#[test]
fn pruning_matches_the_channel_case_insensitively_and_keeps_a_floor() {
    let (_dir, conn) = store();
    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "text",
        None,
    )
    .expect("send");
    conn.execute(
        "UPDATE channel_message SET created = datetime('now','-2 hours') WHERE seq = ?1",
        [m.seq],
    )
    .expect("age");
    channel::set_retention(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        3600,
    )
    .expect("retention");
    let pruned =
        channel::prune(&conn, Some(&ChannelKey::new("GENERAL").unwrap()), None).expect("prune");
    assert_eq!(
        pruned.iter().map(|p| p.emptied).sum::<usize>(),
        1,
        "case must not matter"
    );

    assert!(
        channel::set_retention(
            &conn,
            &Pen::new("james").unwrap(),
            &ChannelKey::new("general").unwrap(),
            60
        )
        .is_err()
    );
    assert!(
        channel::set_retention(
            &conn,
            &Pen::new("james").unwrap(),
            &ChannelKey::new("general").unwrap(),
            0
        )
        .is_ok()
    );
}

#[test]
fn the_roster_excludes_estate_and_the_store_refuses_a_case_variant() {
    let (dir, paths) = temp_store();
    let conn = db::open(&paths).expect("open");
    let err = conn
        .execute("INSERT INTO pen (name, kind) VALUES ('Estate', 'self')", [])
        .expect_err("a case variant of estate must be refused");
    assert!(
        err.to_string().contains("unique regardless of case"),
        "{err}"
    );
    let names: Vec<Pen> = channel::members(&conn, &ChannelKey::new("general").unwrap())
        .expect("members")
        .into_iter()
        .map(|m| m.pen)
        .collect();
    assert!(
        !names.iter().any(|n| n.eq_ignore_ascii_case("estate")),
        "estate has no entity behind it and is never a member: {names:?}"
    );
    let _ = dir;
}

#[test]
fn a_boundary_token_stops_working_once_it_is_stale() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "news",
        None,
    )
    .expect("send");

    channel::present(&conn, &Pen::new("cline").unwrap(), Some("turn")).expect("boundary");
    conn.execute(
        "UPDATE channel_boundary SET at = datetime('now','-10 minutes')
          WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
        [],
    )
    .expect("age the boundary");
    channel::present(&conn, &Pen::new("cline").unwrap(), Some("turn")).expect("a new opportunity");
    let misses: i64 = conn
        .query_row(
            "SELECT MAX(misses) FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| r.get(0),
        )
        .expect("delivery");
    assert_eq!(misses, 2, "a reused token cannot buy permanent immunity");
}

#[test]
fn the_commons_sentinel_is_never_a_channel_member() {
    let (_dir, conn) = store();
    let kind: String = conn
        .query_row("SELECT kind FROM pen WHERE name = 'commons'", [], |r| {
            r.get(0)
        })
        .expect("commons pen");
    assert_eq!(kind, "sentinel");

    let names: Vec<String> = channel::members(&conn, &ChannelKey::new("general").unwrap())
        .expect("members")
        .into_iter()
        .map(|m| m.pen.as_str().to_string())
        .collect();
    assert!(
        !names.iter().any(|n| n == "commons"),
        "the sentinel is not on an open channel roster: {names:?}"
    );

    let m = channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "no sentinel delivery",
        None,
    )
    .expect("send");
    let delivered_to_commons: i64 = conn
        .query_row(
            "SELECT count(*) FROM channel_delivery d JOIN pen p ON p.id = d.pen_id
              WHERE d.seq = ?1 AND p.name = 'commons'",
            params![m.seq],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        delivered_to_commons, 0,
        "open-channel fan-out must not deliver to commons"
    );

    let err = channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("commons").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect_err("the sentinel can never be invited");
    assert!(
        err.to_string().contains("never be a channel member"),
        "{err}"
    );
    assert!(
        channel::members(&conn, &ChannelKey::new("ops_team").unwrap())
            .expect("members")
            .iter()
            .all(|m| m.pen != "commons")
    );
}

#[test]
fn a_finger_cannot_be_invited_to_a_channel() {
    let (_dir, conn) = store();
    conn.execute(
        "INSERT INTO pen (name, kind, parent_id) VALUES ('stet/f-1', 'finger', (SELECT id FROM pen WHERE name='stet'))",
        [],
    )
    .expect("seed a finger");
    let err = channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("stet/f-1").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect_err("a finger is a mechanism, not a member");
    assert!(
        err.to_string().contains("never be a channel member"),
        "{err}"
    );
    assert!(
        channel::members(&conn, &ChannelKey::new("ops_team").unwrap())
            .expect("members")
            .is_empty()
    );
}

#[test]
fn only_a_keeper_may_make_an_invite_only_room_and_its_creator_is_in_it() {
    let (_dir, conn) = store();
    assert!(
        channel::create(
            &conn,
            &Pen::new("stet").unwrap(),
            &ChannelKey::new("hidden").unwrap(),
            "Hidden",
            "list",
            "none"
        )
        .is_err(),
        "invite-only is a policy decision like a gate"
    );
    channel::create(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("hidden").unwrap(),
        "Hidden",
        "list",
        "none",
    )
    .expect("keeper may");
    assert!(
        channel::members(&conn, &ChannelKey::new("hidden").unwrap())
            .expect("members")
            .iter()
            .any(|m| m.pen == "james"),
        "the creator is in the room they made"
    );
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("hidden").unwrap(),
        "hello",
        None,
    )
    .expect("and may speak in it");
}

#[test]
fn leaving_a_channel_ends_its_hold() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "unread incident",
        None,
    )
    .expect("send");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "second",
        None,
    )
    .expect("send");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");
    channel::present(&conn, &Pen::new("cline").unwrap(), None).expect("boundary");
    conn.execute(
        "UPDATE channel_delivery SET presented_at = datetime('now','-5 minutes')
          WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
        [],
    )
    .expect("age the opportunity");
    assert!(
        channel::breach(&conn, &Pen::new("cline").unwrap())
            .expect("breach")
            .is_some()
    );

    channel::leave(
        &conn,
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("leave");
    assert!(
        channel::breach(&conn, &Pen::new("cline").unwrap())
            .expect("breach")
            .is_none(),
        "a pen must not be locked by a room it has left"
    );
    let kept: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert!(
        kept > 0,
        "the receipt survives: you were told, even if you left"
    );
}

#[test]
fn a_waiter_with_no_cursor_starts_at_the_head_and_a_typo_is_not_success() {
    let (_dir, conn) = store();
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("general").unwrap(),
        "old news",
        None,
    )
    .expect("send");
    let head = channel::head(&conn, &Pen::new("cline").unwrap()).expect("head");
    assert!(head > 0, "the head is the newest seq this pen was told");
    assert!(
        channel::since(&conn, &Pen::new("cline").unwrap(), head, 50)
            .expect("since")
            .is_empty(),
        "from the head, nothing has arrived yet"
    );

    let err = channel::prune(
        &conn,
        Some(&ChannelKey::new("no-such-channel").unwrap()),
        None,
    )
    .expect_err("a typo is not 'nothing to prune'");
    assert!(err.to_string().contains("no channel named"), "{err}");
}

#[test]
fn a_long_turn_is_one_opportunity_even_after_the_old_window() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "news",
        None,
    )
    .expect("send");

    assert_eq!(
        channel::present_with_turn(
            &conn,
            &Pen::new("cline").unwrap(),
            Some("step-1"),
            Some("brain-1")
        )
        .expect("first step"),
        1
    );
    // Age past the legacy 120s boundary window, still inside one turn.
    conn.execute(
        "UPDATE channel_boundary SET at = datetime('now','-10 minutes')
          WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
        [],
    )
    .expect("age the turn");
    assert_eq!(
        channel::present_with_turn(
            &conn,
            &Pen::new("cline").unwrap(),
            Some("step-2"),
            Some("brain-1")
        )
        .expect("second step in the same turn"),
        0,
        "the same turn is not a second opportunity"
    );

    let misses: i64 = conn
        .query_row(
            "SELECT MAX(misses) FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| r.get(0),
        )
        .expect("delivery");
    assert_eq!(misses, 1, "one turn, one miss, however long it runs");

    let (counted, total, last_boundary): (i64, i64, String) = conn
        .query_row(
            "SELECT SUM(counted), COUNT(*),
                    (SELECT boundary FROM channel_boundary_event
                      WHERE pen_id = (SELECT id FROM pen WHERE name='cline')
                      ORDER BY id DESC LIMIT 1)
               FROM channel_boundary_event
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("ledger");
    assert_eq!(counted, 1, "only the first presentation counted");
    assert_eq!(total, 2, "the ledger records the repeated step too");
    assert_eq!(last_boundary, "step-2", "and which step was offered again");
}

#[test]
fn a_new_turn_is_a_new_opportunity_and_a_stale_turn_cannot_buy_immunity() {
    let (_dir, conn) = store();
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("sender is a member");
    channel::invite(
        &conn,
        &Pen::new("james").unwrap(),
        &Pen::new("cline").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
    )
    .expect("invite");
    channel::send(
        &conn,
        &Pen::new("james").unwrap(),
        &ChannelKey::new("ops_team").unwrap(),
        "news",
        None,
    )
    .expect("send");

    channel::present_with_turn(
        &conn,
        &Pen::new("cline").unwrap(),
        Some("step-1"),
        Some("brain-1"),
    )
    .expect("turn 1");
    channel::present_with_turn(
        &conn,
        &Pen::new("cline").unwrap(),
        Some("step-2"),
        Some("brain-1"),
    )
    .expect("same turn again");
    channel::present_with_turn(
        &conn,
        &Pen::new("cline").unwrap(),
        Some("step-1"),
        Some("brain-2"),
    )
    .expect("a new turn is a new opportunity");

    let misses = |conn: &Connection| -> i64 {
        conn.query_row(
            "SELECT MAX(misses) FROM channel_delivery
              WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
            [],
            |r| r.get(0),
        )
        .expect("delivery")
    };
    assert_eq!(misses(&conn), 2, "turn 2 counted once");

    // A reused turn token cannot buy permanent immunity: past the fail-safe it counts again (#168).
    conn.execute(
        "UPDATE channel_boundary SET at = datetime('now','-2 hours')
          WHERE pen_id = (SELECT id FROM pen WHERE name='cline')",
        [],
    )
    .expect("age the turn past the fail-safe");
    channel::present_with_turn(
        &conn,
        &Pen::new("cline").unwrap(),
        Some("step-3"),
        Some("brain-2"),
    )
    .expect("stale turn is a new opportunity");
    assert_eq!(misses(&conn), 3, "the fail-safe stops a reused turn token");
}
