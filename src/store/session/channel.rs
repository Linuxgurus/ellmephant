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

    pub fn channel_join(&self, pen: &Pen, channel: &ChannelKey) -> Result<()> {
        channel::join(&self.conn, pen, channel)
    }

    pub fn channel_leave(&self, pen: &Pen, channel: &ChannelKey) -> Result<()> {
        channel::leave(&self.conn, pen, channel)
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

    pub fn channel_present(
        &self,
        pen: &Pen,
        boundary: Option<&str>,
        turn_id: Option<&str>,
    ) -> Result<usize> {
        channel::present_with_turn(&self.conn, pen, boundary, turn_id)
    }

    pub fn channel_invite(&self, actor: &Pen, pen: &Pen, channel: &ChannelKey) -> Result<()> {
        channel::invite(&self.conn, actor, pen, channel)
    }

    pub fn channel_fetch(
        &self,
        pen: &Pen,
        channel: Option<&ChannelKey>,
        limit: i64,
    ) -> Result<Vec<channel::Message>> {
        channel::fetch(&self.conn, pen, channel, limit)
    }

    pub fn channel_create(
        &self,
        pen: &Pen,
        key: &ChannelKey,
        title: &str,
        members: &str,
        gate: &str,
    ) -> Result<channel::Channel> {
        channel::create(&self.conn, pen, key, title, members, gate)
    }

    pub fn channel_set_gate(
        &self,
        pen: &Pen,
        channel: &ChannelKey,
        gate: &str,
    ) -> Result<channel::Channel> {
        channel::set_gate(&self.conn, pen, channel, gate)
    }

    pub fn channel_set_retention(
        &self,
        pen: &Pen,
        channel: &ChannelKey,
        keep_secs: i64,
    ) -> Result<channel::Channel> {
        channel::set_retention(&self.conn, pen, channel, keep_secs)
    }

    pub fn channel_prune(&self, only: Option<&ChannelKey>) -> Result<Vec<channel::Pruned>> {
        channel::prune(&self.conn, only, None)
    }

    pub fn channel_events(&self, channel: &ChannelKey) -> Result<Vec<channel::Event>> {
        channel::events(&self.conn, channel)
    }

    pub fn channel_members(&self, channel: &ChannelKey) -> Result<Vec<channel::Member>> {
        channel::members(&self.conn, channel)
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
        channel: &ChannelKey,
        since: i64,
        limit: i64,
    ) -> Result<Vec<channel::Message>> {
        channel::history(&self.conn, channel, since, limit)
    }

    pub fn channel_gate(&self, pen: &Pen, class: channel::Class) -> Result<()> {
        crate::store::ensure_writable(&self.conn, pen)?;
        channel::gate(&self.conn, pen, class)
    }

    pub fn channel_breach(&self, pen: &Pen) -> Result<Option<channel::Breach>> {
        channel::breach(&self.conn, pen)
    }
}
