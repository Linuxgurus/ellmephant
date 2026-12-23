use super::Session;
use crate::error::Result;
use crate::names::Key;
use crate::store;

impl Session {
    pub fn state_vs_record(
        &self,
        key: &Key,
        limit: usize,
    ) -> Result<store::consistency::StateVsRecord> {
        store::consistency::state_vs_record(&self.conn, &self.reader, key, limit)
    }
}
