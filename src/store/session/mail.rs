use super::Session;
use crate::error::Result;
use crate::names::Pen;
use crate::store::mail;

impl Session {
    pub fn mail_send(
        &self,
        proven: &Pen,
        sender: &Pen,
        recipient: &Pen,
        subject: &str,
        body: &str,
        encoding: &str,
    ) -> Result<mail::Envelope> {
        mail::send(
            &self.conn, proven, sender, recipient, subject, body, encoding,
        )
    }

    pub fn mail_grant(
        &self,
        grantor: &Pen,
        surrogate: &Pen,
        scopes: &str,
        expires_at: Option<&str>,
        note: Option<&str>,
    ) -> Result<mail::Surrogate> {
        mail::grant(&self.conn, grantor, surrogate, scopes, expires_at, note)
    }

    pub fn mail_revoke(&self, grantor: &Pen, surrogate: &Pen) -> Result<usize> {
        mail::revoke(&self.conn, grantor, surrogate)
    }

    pub fn mail_may_open_box(&self, reader: &Pen, requested: &Pen) -> Result<()> {
        mail::may_open_box(reader, requested)
    }

    pub fn mail_surrogates_of(&self, surrogate: &Pen) -> Result<Vec<mail::Surrogate>> {
        mail::surrogates_of(&self.conn, surrogate)
    }

    pub fn mail_index(
        &self,
        recipient: &Pen,
        before: Option<i64>,
        count: usize,
    ) -> Result<Vec<mail::Envelope>> {
        mail::index(&self.conn, recipient, before, count)
    }

    pub fn mail_search(
        &self,
        recipient: &Pen,
        needle: &str,
        before: Option<i64>,
        count: usize,
    ) -> Result<Vec<mail::Envelope>> {
        mail::search(&self.conn, recipient, needle, before, count)
    }

    pub fn mail_get(&mut self, recipient: &Pen, seq: i64) -> Result<(Option<mail::Letter>, i64)> {
        mail::get(&mut self.conn, recipient, seq)
    }

    pub fn mail_next(
        &mut self,
        recipient: &Pen,
        after: Option<i64>,
    ) -> Result<(Option<mail::Letter>, i64)> {
        mail::next(&mut self.conn, recipient, after)
    }

    pub fn mail_unread(&self, recipient: &Pen) -> Result<i64> {
        mail::unread(&self.conn, recipient)
    }

    pub fn mail_head(&self, recipient: &Pen) -> Result<i64> {
        mail::head(&self.conn, recipient)
    }

    pub fn mail_prune(&self, keep_days: i64) -> Result<usize> {
        mail::prune(&self.conn, keep_days)
    }
}
