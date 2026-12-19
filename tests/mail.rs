mod common;

use common::temp_store;
use ellmephant::store::mail;
use ellmephant::{Result, db};

#[test]
fn a_letter_is_stored_addressed_and_stamped() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let sent = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("Twine").unwrap(),
        "the claim race",
        "I think the retry is wrong. Object?",
        "",
    )?;
    assert!(sent.seq > 0, "a letter gets a seq");
    assert!(!sent.at.is_empty(), "and a stamp");
    assert_eq!(sent.sender, "stet");
    assert_eq!(sent.subject, "the claim race");
    assert_eq!(sent.encoding, "text", "encoding defaults to text");
    assert_eq!(
        sent.bytes,
        "I think the retry is wrong. Object?".len() as i64
    );

    let inbox = mail::index(
        &conn,
        &ellmephant::names::Pen::new("twine").unwrap(),
        None,
        50,
    )?;
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].seq, sent.seq);
    Ok(())
}

#[test]
fn before_pages_the_box_newest_first() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let first = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let second = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "two",
        "second",
        "text",
    )?;
    let _other = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        "elsewhere",
        "not twine's",
        "text",
    )?;

    let all = mail::index(
        &conn,
        &ellmephant::names::Pen::new("twine").unwrap(),
        None,
        50,
    )?;
    assert_eq!(all.len(), 2, "only twine's box");
    assert_eq!(all[0].seq, second.seq, "newest first");
    assert_eq!(all[1].seq, first.seq);

    let older = mail::index(
        &conn,
        &ellmephant::names::Pen::new("twine").unwrap(),
        Some(second.seq),
        50,
    )?;
    assert_eq!(older.len(), 1, "everything before the seq");
    assert_eq!(older[0].seq, first.seq);

    assert_eq!(
        mail::head(&conn, &ellmephant::names::Pen::new("twine").unwrap())?,
        second.seq,
        "head is the newest"
    );
    assert_eq!(
        mail::head(&conn, &ellmephant::names::Pen::new("nobody").unwrap())?,
        0,
        "an empty box is 0, not an error"
    );
    Ok(())
}

#[test]
fn the_body_is_fetched_on_demand_never_copied_into_an_envelope() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let body = "a report that is not a memory yet ".repeat(100);

    let sent = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet/finger-1").unwrap(),
        &ellmephant::names::Pen::new("stet/finger-1").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "report",
        &body,
        "text",
    )?;
    assert_eq!(sent.bytes, body.len() as i64);

    let letter = mail::read(&conn, sent.seq)?.expect("the letter");
    assert_eq!(letter.body, body, "the whole body, verbatim");
    assert_eq!(letter.recipient, "stet");
    assert_eq!(
        letter.envelope.sender, "stet/finger-1",
        "provenance survives"
    );

    assert!(
        mail::read(&conn, sent.seq + 999)?.is_none(),
        "a missing seq is None"
    );
    Ok(())
}

#[test]
fn a_letter_is_refused_when_it_is_not_a_letter() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    assert!(ellmephant::names::Pen::new("").is_err(), "no sender");
    assert!(ellmephant::names::Pen::new("  ").is_err(), "no recipient");
    assert!(
        mail::send(
            &conn,
            &ellmephant::names::Pen::new("stet").unwrap(),
            &ellmephant::names::Pen::new("stet").unwrap(),
            &ellmephant::names::Pen::new("twine").unwrap(),
            "s",
            "   ",
            "text"
        )
        .is_err(),
        "no body"
    );

    let huge = "x".repeat(mail::MAX_BODY_BYTES + 1);
    let err = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "big",
        &huge,
        "text",
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("cap"),
        "the refusal says what the cap is: {msg}"
    );
    Ok(())
}

#[test]
fn a_prune_cannot_make_old_mail_look_new() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let first = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let second = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "two",
        "second",
        "text",
    )?;

    conn.execute("UPDATE mail SET at = datetime('now', '-30 days')", [])?;
    assert_eq!(mail::prune(&conn, 7)?, 2, "both aged out");
    assert_eq!(
        mail::head(&conn, &ellmephant::names::Pen::new("twine").unwrap())?,
        0,
        "the box is empty"
    );

    let third = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "three",
        "third",
        "text",
    )?;
    assert!(
        third.seq > second.seq,
        "a new letter must be NEWER than the pruned ones ({} !> {})",
        third.seq,
        second.seq
    );
    assert!(third.seq > first.seq);
    Ok(())
}

#[test]
fn an_encoded_body_keeps_its_encoding() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let sent = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "a patch",
        "H4sIAAAA",
        "gzip+base64",
    )?;
    assert_eq!(sent.encoding, "gzip+base64");
    assert_eq!(
        mail::read(&conn, sent.seq)?
            .expect("letter")
            .envelope
            .encoding,
        "gzip+base64",
        "the reader is told how to read it"
    );
    Ok(())
}

#[test]
fn a_short_page_reports_its_own_top_not_the_boxs() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    for n in 0..40 {
        mail::send(
            &conn,
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("stet").unwrap(),
            &format!("letter {n}"),
            "body",
            "text",
        )?;
    }

    let page = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
        10,
    )?;
    let page_bottom = page.iter().map(|e| e.seq).min().expect("a full page");
    let box_top = mail::head(&conn, &ellmephant::names::Pen::new("stet").unwrap())?;

    assert_eq!(page.len(), 10, "a page is a page");
    assert!(
        page_bottom < box_top,
        "the page's bottom ({page_bottom}) is NOT the box's top ({box_top}) — reporting one as the \
         other is the defect, and the answer now carries both"
    );
    assert_eq!(
        page_bottom, page[9].seq,
        "the page bottom is its oldest letter"
    );
    assert_eq!(
        box_top, 40,
        "the box top is every letter ever addressed to it"
    );
    Ok(())
}

#[test]
fn an_unauthorized_sender_is_refused_by_name() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let err = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("may not send as"), "{msg}");
    assert!(msg.contains("james"), "{msg}");
    Ok(())
}

#[test]
fn a_granted_surrogate_sends_and_the_letter_says_who_typed_it() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let grant = mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        None,
        Some("asleep"),
    )?;

    let env = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )?;
    assert_eq!(env.sender, "james", "the letter is from the grantor");
    assert_eq!(
        env.sent_by.as_deref(),
        Some("cline"),
        "and it says who typed it"
    );

    assert_eq!(
        env.sent_under.as_deref(),
        Some(grant.granted_at.as_str()),
        "the receipt names the grant that authorised it"
    );

    let letter = mail::read(&conn, env.seq)?.expect("letter");
    assert_eq!(letter.envelope.sent_by.as_deref(), Some("cline"));
    assert_eq!(
        letter.envelope.sent_under.as_deref(),
        Some(grant.granted_at.as_str())
    );
    Ok(())
}

#[test]
fn revoking_a_grant_refuses_the_very_next_letter() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        None,
        None,
    )?;
    assert!(
        mail::send(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("stet").unwrap(),
            "s",
            "b",
            "text"
        )
        .is_ok()
    );

    assert_eq!(
        mail::revoke(
            &conn,
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("cline").unwrap()
        )?,
        1
    );
    let err = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )
    .unwrap_err();
    assert!(err.to_string().contains("may not send as"), "{err}");
    Ok(())
}

#[test]
fn an_expired_grant_is_refused() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        Some("2000-01-01 00:00:00"),
        None,
    )?;

    let err = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )
    .unwrap_err();
    assert!(err.to_string().contains("may not send as"), "{err}");
    Ok(())
}

#[test]
fn an_rfc3339_past_deadline_is_not_live() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let grant = mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        Some("2000-01-01T00:00:00Z"),
        None,
    )?;
    assert_eq!(
        grant.expires_at.as_deref(),
        Some("2000-01-01 00:00:00"),
        "the deadline is canonicalised to UTC at write time"
    );

    let err = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )
    .unwrap_err();
    assert!(err.to_string().contains("may not send as"), "{err}");
    Ok(())
}

#[test]
fn an_rfc3339_future_deadline_is_live_and_converted_to_utc() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let grant = mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        Some("2999-01-01T01:00:00+02:00"),
        None,
    )?;
    assert_eq!(
        grant.expires_at.as_deref(),
        Some("2998-12-31 23:00:00"),
        "an offset is folded into UTC"
    );

    let env = mail::send(
        &conn,
        &ellmephant::names::Pen::new("cline").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "b",
        "text",
    )?;
    assert_eq!(env.sender, "james");
    Ok(())
}

#[test]
fn a_garbage_deadline_is_refused_at_grant_time() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    for bad in [
        "later",
        "never",
        "2026-13-01T00:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-01-01",
    ] {
        let err = mail::grant(
            &conn,
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("cline").unwrap(),
            "send",
            Some(bad),
            None,
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("RFC3339") && msg.contains("YYYY-MM-DD HH:MM:SS"),
            "{bad}: {msg}"
        );
    }
    let count: i64 = conn.query_row("SELECT count(*) FROM mail_surrogate", [], |r| r.get(0))?;
    assert_eq!(count, 0, "nothing is silently stored");
    Ok(())
}

#[test]
fn a_null_deadline_remains_standing() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let grant = mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        None,
        None,
    )?;
    assert!(grant.expires_at.is_none());
    assert!(
        mail::may_send_as(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap()
        )
        .is_ok()
    );
    Ok(())
}

#[test]
fn the_owner_is_the_only_reader() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    // There is no grant that opens someone else's letters.
    for scope in ["read", "ack"] {
        let err = mail::grant(
            &conn,
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("cline").unwrap(),
            scope,
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("send"), "{scope}: {err}");
    }
    assert!(
        !mail::may_read_box(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap()
        )?,
        "a stranger may not read the box"
    );
    assert!(
        mail::may_read_box(
            &conn,
            &ellmephant::names::Pen::new("JAMES").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap()
        )?,
        "the owner may, however the name is typed"
    );

    // The one scope left is speaking as a pen, not touching its box.
    mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "send",
        None,
        None,
    )?;
    assert!(
        mail::may_send_as(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap()
        )
        .is_ok(),
        "send"
    );
    assert!(
        !mail::may_read_box(
            &conn,
            &ellmephant::names::Pen::new("cline").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap()
        )?,
        "not read"
    );
    Ok(())
}

#[test]
fn reading_marks_the_letter_read() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let one = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let two = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "two",
        "second",
        "text",
    )?;

    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        2,
        "nothing read yet"
    );
    assert_eq!(mail::mark_read(&conn, one.seq)?, 1);
    assert_eq!(
        mail::mark_read(&conn, one.seq)?,
        0,
        "marking read twice is idempotent"
    );

    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        1,
        "one left unread"
    );

    let fresh = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
        50,
    )?;
    assert_eq!(fresh.len(), 2, "the page is the box, read or not");
    assert_eq!(fresh[0].seq, two.seq, "newest first");
    assert!(!fresh[0].read, "the unread one still says so");
    assert_eq!(fresh[1].seq, one.seq);
    assert!(fresh[1].read, "the read letter says so");

    let before_one = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        Some(one.seq),
        50,
    )?;
    assert!(before_one.is_empty(), "`before` pages by seq");
    Ok(())
}

#[test]
fn unread_is_a_count_of_the_boxs_letters_not_a_seq_delta() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let mine = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "one",
        "first",
        "text",
    )?;
    for n in 0..5 {
        mail::send(
            &conn,
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("james").unwrap(),
            &ellmephant::names::Pen::new("someone-else").unwrap(),
            &format!("elsewhere {n}"),
            "body",
            "text",
        )?;
    }
    mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "two",
        "second",
        "text",
    )?;

    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        2,
        "two letters of mine, not seven seqs"
    );
    mail::mark_read(&conn, mine.seq)?;
    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        1
    );
    Ok(())
}

#[test]
fn unknown_scopes_are_refused() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let err = mail::grant(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("cline").unwrap(),
        "write",
        None,
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("scopes"), "{err}");
    Ok(())
}

#[test]
fn ordinary_letters_carry_no_sent_by() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let env = mail::send(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &ellmephant::names::Pen::new("twine").unwrap(),
        "s",
        "b",
        "text",
    )?;
    assert!(env.sent_by.is_none());
    assert!(
        env.sent_under.is_none(),
        "nothing authorised, nothing to cite"
    );
    Ok(())
}

#[test]
fn index_is_newest_first_and_unread_counts_the_whole_box() -> Result<()> {
    let (_dir, paths) = temp_store();
    let mut conn = db::open(&paths)?;

    let first = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let second = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "two",
        "second",
        "text",
    )?;
    let page = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
        1,
    )?;
    assert_eq!(page.len(), 1, "a page is bounded by count");
    assert_eq!(
        page[0].seq, second.seq,
        "the page starts at the newest letter"
    );
    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        2,
        "unread is not the page's count"
    );

    mail::get(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        first.seq,
    )?;
    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        1,
        "getting a letter moves the box count, not the page"
    );
    Ok(())
}

#[test]
fn index_cuts_the_subject_but_get_returns_it_whole() -> Result<()> {
    let (_dir, paths) = temp_store();
    let mut conn = db::open(&paths)?;
    let subject = "s".repeat(mail::TITLE_CHARS + 30);

    let sent = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        &subject,
        "body",
        "text",
    )?;
    let page = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
        10,
    )?;
    assert_eq!(
        page[0].subject.chars().count(),
        mail::TITLE_CHARS,
        "the index's title is a bounded view"
    );
    assert!(page[0].subject.ends_with('…'), "{:?}", page[0].subject);

    let (letter, _) = mail::get(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        sent.seq,
    )?;
    assert_eq!(
        letter.expect("letter").envelope.subject,
        subject,
        "the whole subject is in get"
    );
    Ok(())
}

#[test]
fn next_is_the_oldest_unread_and_marks_it_in_the_same_breath() -> Result<()> {
    let (_dir, paths) = temp_store();
    let mut conn = db::open(&paths)?;

    let one = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let two = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "two",
        "second",
        "text",
    )?;
    let three = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "three",
        "third",
        "text",
    )?;

    let (letter, unread) = mail::next(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
    )?;
    assert_eq!(letter.expect("first letter").envelope.seq, one.seq);
    assert_eq!(unread, 2, "the remaining count, not the delivered one");

    let (letter, _) = mail::next(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
    )?;
    assert_eq!(letter.expect("second letter").envelope.seq, two.seq);

    let (letter, unread) = mail::next(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
    )?;
    assert_eq!(letter.expect("third letter").envelope.seq, three.seq);
    assert_eq!(unread, 0);
    assert!(
        mail::next(
            &mut conn,
            &ellmephant::names::Pen::new("stet").unwrap(),
            None
        )?
        .0
        .is_none(),
        "empty queue"
    );
    Ok(())
}

#[test]
fn next_after_is_a_join_handshake_not_a_cursor() -> Result<()> {
    let (_dir, paths) = temp_store();
    let mut conn = db::open(&paths)?;

    let one = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "one",
        "first",
        "text",
    )?;
    let two = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "two",
        "second",
        "text",
    )?;

    let head = mail::index(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
        1,
    )?[0]
        .seq;
    assert_eq!(head, two.seq);

    let (letter, unread) = mail::next(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        Some(head),
    )?;
    assert!(letter.is_none(), "joining after head skips the backlog");
    assert_eq!(unread, 2, "and does not move the flag");

    let (letter, _) = mail::next(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        None,
    )?;
    assert_eq!(letter.expect("first letter").envelope.seq, one.seq);
    Ok(())
}

#[test]
fn get_marks_read_idempotently_and_will_not_open_another_box() -> Result<()> {
    let (_dir, paths) = temp_store();
    let mut conn = db::open(&paths)?;

    let sent = mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "s",
        "body",
        "text",
    )?;
    let (letter, unread) = mail::get(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        sent.seq,
    )?;
    assert!(
        letter.expect("letter").envelope.read,
        "the fetch is the read"
    );
    assert_eq!(unread, 0);

    let (again, _) = mail::get(
        &mut conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        sent.seq,
    )?;
    assert!(again.expect("letter").envelope.read, "idempotent");

    let (not_yours, _) = mail::get(
        &mut conn,
        &ellmephant::names::Pen::new("twine").unwrap(),
        sent.seq,
    )?;
    assert!(
        not_yours.is_none(),
        "a seq from another pen's spool is not found"
    );
    Ok(())
}

#[test]
fn search_reads_subject_body_and_sender_and_never_marks_read() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    mail::send(
        &conn,
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("james").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "the deploy plan",
        "velero restores the volume",
        "text",
    )?;
    mail::send(
        &conn,
        &ellmephant::names::Pen::new("twin").unwrap(),
        &ellmephant::names::Pen::new("twin").unwrap(),
        &ellmephant::names::Pen::new("stet").unwrap(),
        "unrelated",
        "nothing to see",
        "text",
    )?;

    let by_body = mail::search(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        "velero",
        None,
        10,
    )?;
    assert_eq!(by_body.len(), 1, "the body is indexed");
    assert!(!by_body[0].read, "search is a view");

    let by_subject = mail::search(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        "deploy plan",
        None,
        10,
    )?;
    assert_eq!(by_subject.len(), 1, "every term must appear");

    let by_sender = mail::search(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        "twin",
        None,
        10,
    )?;
    assert_eq!(by_sender.len(), 1, "the sender is indexed");

    assert_eq!(
        mail::unread(&conn, &ellmephant::names::Pen::new("stet").unwrap())?,
        2,
        "no search moved the flag"
    );
    let older = mail::search(
        &conn,
        &ellmephant::names::Pen::new("stet").unwrap(),
        "velero",
        Some(by_body[0].seq),
        10,
    )?;
    assert!(older.is_empty(), "`before` pages the matches");
    assert!(
        mail::search(
            &conn,
            &ellmephant::names::Pen::new("stet").unwrap(),
            "x",
            None,
            10
        )
        .is_err(),
        "a one-letter term is refused"
    );
    Ok(())
}
