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
        "stet",
        "stet",
        "Twine",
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

    let inbox = mail::inbox(&conn, "twine", None, 50)?;
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].seq, sent.seq);
    Ok(())
}

#[test]
fn since_pages_the_box_after_a_seq() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let first = mail::send(&conn, "stet", "stet", "twine", "one", "first", "text")?;
    let second = mail::send(&conn, "stet", "stet", "twine", "two", "second", "text")?;
    let _other = mail::send(
        &conn,
        "stet",
        "stet",
        "james",
        "elsewhere",
        "not twine's",
        "text",
    )?;

    let all = mail::inbox(&conn, "twine", Some(0), 50)?;
    assert_eq!(all.len(), 2, "only twine's box");
    assert_eq!(all[0].seq, first.seq, "oldest first");
    assert_eq!(all[1].seq, second.seq);

    let unread = mail::inbox(&conn, "twine", Some(first.seq), 50)?;
    assert_eq!(unread.len(), 1, "everything after the seq");
    assert_eq!(unread[0].seq, second.seq);

    assert_eq!(
        mail::head(&conn, "twine")?,
        second.seq,
        "head is the newest"
    );
    assert_eq!(
        mail::head(&conn, "nobody")?,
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
        "stet/finger-1",
        "stet/finger-1",
        "stet",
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

    assert!(
        mail::send(&conn, "", "", "twine", "s", "b", "text").is_err(),
        "no sender"
    );
    assert!(
        mail::send(&conn, "stet", "stet", "  ", "s", "b", "text").is_err(),
        "no recipient"
    );
    assert!(
        mail::send(&conn, "stet", "stet", "twine", "s", "   ", "text").is_err(),
        "no body"
    );

    let huge = "x".repeat(mail::MAX_BODY_BYTES + 1);
    let err = mail::send(&conn, "stet", "stet", "twine", "big", &huge, "text").unwrap_err();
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

    let first = mail::send(&conn, "stet", "stet", "twine", "one", "first", "text")?;
    let second = mail::send(&conn, "stet", "stet", "twine", "two", "second", "text")?;

    conn.execute("UPDATE mail SET at = datetime('now', '-30 days')", [])?;
    assert_eq!(mail::prune(&conn, 7)?, 2, "both aged out");
    assert_eq!(mail::head(&conn, "twine")?, 0, "the box is empty");

    let third = mail::send(&conn, "stet", "stet", "twine", "three", "third", "text")?;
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
        "stet",
        "stet",
        "twine",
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
            "james",
            "james",
            "stet",
            &format!("letter {n}"),
            "body",
            "text",
        )?;
    }

    let page = mail::inbox(&conn, "stet", Some(0), 10)?;
    let page_top = page.iter().map(|e| e.seq).max().expect("a full page");
    let box_top = mail::head(&conn, "stet")?;

    assert_eq!(page.len(), 10, "a page is a page");
    assert!(
        page_top < box_top,
        "the page's top ({page_top}) is NOT the box's top ({box_top}) — reporting one as the other \
         is the defect, and the answer now carries both"
    );
    assert_eq!(page_top, page[9].seq, "the page top is its last letter");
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

    let err = mail::send(&conn, "cline", "james", "stet", "s", "b", "text").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("may not send as"), "{msg}");
    assert!(msg.contains("james"), "{msg}");
    Ok(())
}

#[test]
fn a_granted_surrogate_sends_and_the_letter_says_who_typed_it() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let grant = mail::grant(&conn, "james", "cline", "send", None, Some("asleep"))?;

    let env = mail::send(&conn, "cline", "james", "stet", "s", "b", "text")?;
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
    mail::grant(&conn, "james", "cline", "send", None, None)?;
    assert!(mail::send(&conn, "cline", "james", "stet", "s", "b", "text").is_ok());

    assert_eq!(mail::revoke(&conn, "james", "cline")?, 1);
    let err = mail::send(&conn, "cline", "james", "stet", "s", "b", "text").unwrap_err();
    assert!(err.to_string().contains("may not send as"), "{err}");
    Ok(())
}

#[test]
fn an_expired_grant_is_refused() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    mail::grant(
        &conn,
        "james",
        "cline",
        "send",
        Some("2000-01-01 00:00:00"),
        None,
    )?;

    let err = mail::send(&conn, "cline", "james", "stet", "s", "b", "text").unwrap_err();
    assert!(err.to_string().contains("may not send as"), "{err}");
    Ok(())
}

#[test]
fn the_owner_is_the_only_reader() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    // There is no grant that opens someone else's letters.
    for scope in ["read", "ack"] {
        let err = mail::grant(&conn, "james", "cline", scope, None, None).unwrap_err();
        assert!(err.to_string().contains("send"), "{scope}: {err}");
    }
    assert!(
        !mail::may_read_box(&conn, "cline", "james")?,
        "a stranger may not read the box"
    );
    assert!(
        mail::may_read_box(&conn, "JAMES", "james")?,
        "the owner may, however the name is typed"
    );

    // The one scope left is speaking as a pen, not touching its box.
    mail::grant(&conn, "james", "cline", "send", None, None)?;
    assert!(mail::may_send_as(&conn, "cline", "james").is_ok(), "send");
    assert!(!mail::may_read_box(&conn, "cline", "james")?, "not read");
    Ok(())
}

#[test]
fn reading_marks_the_letter_read() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let one = mail::send(&conn, "james", "james", "stet", "one", "first", "text")?;
    let two = mail::send(&conn, "james", "james", "stet", "two", "second", "text")?;

    assert_eq!(mail::unread(&conn, "stet")?, 2, "nothing read yet");
    assert_eq!(mail::mark_read(&conn, one.seq)?, 1);
    assert_eq!(
        mail::mark_read(&conn, one.seq)?,
        0,
        "marking read twice is idempotent"
    );

    assert_eq!(mail::unread(&conn, "stet")?, 1, "one left unread");

    let fresh = mail::inbox(&conn, "stet", None, 50)?;
    assert_eq!(fresh.len(), 2, "the page is the box, read or not");
    assert_eq!(fresh[0].seq, one.seq);
    assert!(fresh[0].read, "the read letter says so");
    assert_eq!(fresh[1].seq, two.seq);
    assert!(!fresh[1].read, "the unread one still says so");

    let after_one = mail::inbox(&conn, "stet", Some(one.seq), 50)?;
    assert_eq!(after_one.len(), 1, "`since` pages by seq");
    assert_eq!(after_one[0].seq, two.seq);
    Ok(())
}

#[test]
fn unread_is_a_count_of_the_boxs_letters_not_a_seq_delta() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;

    let mine = mail::send(&conn, "james", "james", "stet", "one", "first", "text")?;
    for n in 0..5 {
        mail::send(
            &conn,
            "james",
            "james",
            "someone-else",
            &format!("elsewhere {n}"),
            "body",
            "text",
        )?;
    }
    mail::send(&conn, "james", "james", "stet", "two", "second", "text")?;

    assert_eq!(
        mail::unread(&conn, "stet")?,
        2,
        "two letters of mine, not seven seqs"
    );
    mail::mark_read(&conn, mine.seq)?;
    assert_eq!(mail::unread(&conn, "stet")?, 1);
    Ok(())
}

#[test]
fn unknown_scopes_are_refused() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let err = mail::grant(&conn, "james", "cline", "write", None, None).unwrap_err();
    assert!(err.to_string().contains("scopes"), "{err}");
    Ok(())
}

#[test]
fn ordinary_letters_carry_no_sent_by() -> Result<()> {
    let (_dir, paths) = temp_store();
    let conn = db::open(&paths)?;
    let env = mail::send(&conn, "stet", "stet", "twine", "s", "b", "text")?;
    assert!(env.sent_by.is_none());
    assert!(
        env.sent_under.is_none(),
        "nothing authorised, nothing to cite"
    );
    Ok(())
}
