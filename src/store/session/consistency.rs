use super::Session;
use crate::error::Result;
use crate::names::{Key, Pen};
use crate::store;

impl Session {
    pub fn recheck(
        &self,
        key: &Key,
        pen: &Pen,
        note: Option<&str>,
        next: Option<&str>,
    ) -> Result<store::consistency::RecheckOutcome> {
        store::consistency::recheck(&self.conn, key, pen, note, next)
    }

    pub fn assert_edge(
        &self,
        from: &Key,
        to: &str,
        rel: store::links::Rel,
        pen: &Pen,
    ) -> Result<store::consistency::Edge> {
        store::consistency::assert_edge(&self.conn, from, to, rel, pen)
    }

    pub fn remove_edge(
        &self,
        from: &Key,
        to: &str,
        rel: store::links::Rel,
        pen: &Pen,
    ) -> Result<bool> {
        store::consistency::remove_edge(&self.conn, from, to, rel, pen)
    }

    pub fn edges(
        &self,
        key: Option<&str>,
        rel: Option<store::links::Rel>,
    ) -> Result<Vec<store::consistency::Edge>> {
        store::consistency::list_edges(&self.conn, &self.reader, key, rel)
    }

    pub fn due(&self) -> Result<Vec<store::consistency::DueItem>> {
        store::consistency::due(&self.conn, &self.reader)
    }

    pub fn queue(&self) -> Result<store::consistency::Queue> {
        store::consistency::queue(&self.conn, &self.reader)
    }

    pub fn state_vs_record(
        &self,
        key: &Key,
        limit: usize,
    ) -> Result<store::consistency::StateVsRecord> {
        store::consistency::state_vs_record(&self.conn, &self.reader, key, limit)
    }
}
