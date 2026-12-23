use super::Session;
use crate::error::Result;
use crate::names::{ChannelKey, Pen};
use crate::store::channel;

impl Session {
    pub fn channels(&self) -> Result<Vec<channel::Channel>> {
        channel::channels(&self.conn)
    }

    pub fn channel_unread(&self, pen: &Pen) -> Result<Vec<channel::Unread>> {
        channel::unread(&self.conn, pen)
    }

    pub fn channel_send(
        &self,
        pen: &Pen,
        channel: &ChannelKey,
        body: &str,
        reply_to: Option<i64>,
    ) -> Result<channel::Message> {
        channel::send(&self.conn, pen, channel, body, reply_to)
    }

    pub fn channel_create(
        &self,
        pen: &Pen,
        key: &ChannelKey,
        title: &str,
    ) -> Result<channel::Channel> {
        channel::create(&self.conn, pen, key, title)
    }

    pub fn channel_head(&self, pen: &Pen) -> Result<i64> {
        channel::head(&self.conn, pen)
    }

    pub fn channel_since(
        &self,
        pen: &Pen,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<channel::Message>> {
        channel::since(&self.conn, pen, after_seq, limit)
    }

    pub fn channel_history(
        &self,
        pen: &Pen,
        channel: &ChannelKey,
        since: i64,
        limit: i64,
    ) -> Result<Vec<channel::Message>> {
        channel::history(&self.conn, pen, channel, since, limit)
    }
}
