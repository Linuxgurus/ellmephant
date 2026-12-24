use super::Session;
use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store;
use crate::store::links::Kind;

impl Session {
    pub fn erase_history(&self, key: &Key) -> Result<usize> {
        if store::get(&self.conn, key)?.is_some() {
            return Err(Error::Invalid(format!(
                "`{key}` still exists: its history is the only copy of what it said. Delete the memory first (which snapshots it), then erase its history."
            )));
        }
        store::version::erase(&self.conn, Kind::Memory, key)
    }

    pub fn history_search(
        &self,
        phrase: &str,
        limit: usize,
    ) -> Result<Vec<store::version::HistoryMatch>> {
        let resolver = self.resolver();
        store::version::search_visible(&self.conn, Kind::Memory, phrase, limit, |key| {
            resolver.allows(&self.conn, key).unwrap_or(false)
        })
    }

    pub fn erase_orphan_history(&self) -> Result<(usize, usize)> {
        store::version::erase_orphans(&self.conn, Kind::Memory)
    }

    pub fn erase_older_history(
        &self,
        keep: usize,
        acted_by: &Pen,
    ) -> Result<store::version::Retention> {
        store::version::erase_older_than(&self.conn, keep, Some(acted_by))
    }
}
