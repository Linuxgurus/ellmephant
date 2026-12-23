use super::Session;
use crate::error::Result;
use crate::names::Key;
use crate::names::Pen;
use crate::store::rewrite::{self, RebalanceOutcome, SplitOutcome, SplitPart};

impl Session {
    pub fn split_memory(
        &self,
        source: &Key,
        parts: Vec<SplitPart>,
        acted_by: Option<&Pen>,
    ) -> Result<SplitOutcome> {
        rewrite::split(&self.conn, source, parts, acted_by)
    }

    pub fn rebalance_memory(
        &self,
        from: &Key,
        to: &Key,
        fact: &str,
        acted_by: Option<&Pen>,
    ) -> Result<RebalanceOutcome> {
        rewrite::rebalance(&self.conn, from, to, fact, acted_by)
    }
}
