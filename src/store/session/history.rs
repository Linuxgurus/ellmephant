use super::Session;
use crate::error::{Error, Result};
use crate::names::{Key, Pen};
use crate::store;
use crate::store::links::Kind;

impl Session {
    pub fn erase_history(&self, key: &Key) -> Result<usize> {
        self.erase_history_of(Kind::Memory, key)
    }

    pub fn erase_history_of(&self, kind: Kind, key: &Key) -> Result<usize> {
        match kind {
            Kind::Memory => {
                if store::get(&self.conn, key)?.is_some() {
                    return Err(Error::Invalid(format!(
                        "`{key}` still exists: its history is the only copy of what it said. Delete the memory first (which snapshots it), then erase its history."
                    )));
                }
            }
            Kind::Project => {
                if store::project::get(&self.conn, key)?.is_some() {
                    return Err(Error::Invalid(format!(
                        "`{key}` still exists: its history is the only copy of what it said. Delete the project first (which snapshots it), then erase its history."
                    )));
                }
            }
        }
        store::version::erase(&self.conn, kind, key)
    }

    pub fn erase_history_any(&self, key: &Key) -> Result<usize> {
        if store::get(&self.conn, key)?.is_some() || store::project::get(&self.conn, key)?.is_some()
        {
            return Err(Error::Invalid(format!(
                "`{key}` still exists: its history is the only copy of what it said. Delete the row first (which snapshots it), then erase its history."
            )));
        }
        let memory = store::version::erase(&self.conn, Kind::Memory, key)?;
        let project = store::version::erase(&self.conn, Kind::Project, key)?;
        Ok(memory + project)
    }

    pub fn history_search(
        &self,
        phrase: &str,
        limit: usize,
    ) -> Result<Vec<store::version::HistoryMatch>> {
        self.history_search_of(Kind::Memory, phrase, limit)
    }

    pub fn history_search_of(
        &self,
        kind: Kind,
        phrase: &str,
        limit: usize,
    ) -> Result<Vec<store::version::HistoryMatch>> {
        match kind {
            Kind::Memory => {
                let resolver = self.resolver();
                store::version::search_visible(&self.conn, kind, phrase, limit, |key| {
                    resolver.allows(&self.conn, key).unwrap_or(false)
                })
            }
            Kind::Project => {
                store::version::search_visible(&self.conn, kind, phrase, limit, |_| true)
            }
        }
    }

    pub fn erase_orphan_history(&self) -> Result<(usize, usize)> {
        let (memory_keys, memory_versions) =
            store::version::erase_orphans(&self.conn, Kind::Memory)?;
        let (project_keys, project_versions) =
            store::version::erase_orphans(&self.conn, Kind::Project)?;
        Ok((
            memory_keys + project_keys,
            memory_versions + project_versions,
        ))
    }

    pub fn erase_orphan_history_of(&self, kind: Kind) -> Result<(usize, usize)> {
        store::version::erase_orphans(&self.conn, kind)
    }

    pub fn erase_older_history(
        &self,
        keep: usize,
        acted_by: &Pen,
    ) -> Result<store::version::Retention> {
        store::version::erase_older_than(&self.conn, keep, Some(acted_by))
    }
}
