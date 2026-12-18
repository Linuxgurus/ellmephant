use super::Session;
use crate::error::Result;
use crate::store::mail;

impl Session {
    pub fn mail_send(
        &self,
        proven: &str,
        sender: &str,
        recipient: &str,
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
        grantor: &str,
        surrogate: &str,
        scopes: &str,
        expires_at: Option<&str>,
        note: Option<&str>,
    ) -> Result<mail::Surrogate> {
        mail::grant(&self.conn, grantor, surrogate, scopes, expires_at, note)
    }

    pub fn mail_revoke(&self, grantor: &str, surrogate: &str) -> Result<usize> {
        mail::revoke(&self.conn, grantor, surrogate)
    }

    pub fn mail_may_open_box(&self, reader: &str, requested: &str) -> Result<()> {
        mail::may_open_box(reader, requested)
    }

    pub fn mail_surrogates_of(&self, surrogate: &str) -> Result<Vec<mail::Surrogate>> {
        mail::surrogates_of(&self.conn, surrogate)
    }

    pub fn mail_index(
        &self,
        recipient: &str,
        before: Option<i64>,
        count: usize,
    ) -> Result<Vec<mail::Envelope>> {
        mail::index(&self.conn, recipient, before, count)
    }

    pub fn mail_search(
        &self,
        recipient: &str,
        needle: &str,
        before: Option<i64>,
        count: usize,
    ) -> Result<Vec<mail::Envelope>> {
        mail::search(&self.conn, recipient, needle, before, count)
    }

    pub fn mail_get(&mut self, recipient: &str, seq: i64) -> Result<(Option<mail::Letter>, i64)> {
        mail::get(&mut self.conn, recipient, seq)
    }

    pub fn mail_next(
        &mut self,
        recipient: &str,
        after: Option<i64>,
    ) -> Result<(Option<mail::Letter>, i64)> {
        mail::next(&mut self.conn, recipient, after)
    }

    pub fn mail_unread(&self, recipient: &str) -> Result<i64> {
        mail::unread(&self.conn, recipient)
    }

    pub fn mail_head(&self, recipient: &str) -> Result<i64> {
        mail::head(&self.conn, recipient)
    }

    pub fn mail_prune(&self, keep_days: i64) -> Result<usize> {
        mail::prune(&self.conn, keep_days)
    }
}
