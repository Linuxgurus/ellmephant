use super::Session;
use crate::error::Result;
use crate::names::Key;
use crate::names::Pen;
use crate::store::audience::Reader;
use crate::store::consolidator::{
    self, ForgetExecution, GroupPull, Item, Neighbours, RebalanceOutcome, Receipt, ReceiptInput,
    SplitOutcome, SplitPart,
};

impl Session {
    pub fn short_term_claim(&self, caller: &Pen) -> Result<Option<Item>> {
        consolidator::claim(&self.conn, caller)
    }

    pub fn short_term_group_peek(&self, limit: usize) -> Result<GroupPull> {
        let max_distance = self.default_max_distance();
        self.encoder.with_optional(|embedder, _embedder_error| {
            consolidator::group_peek(&self.conn, embedder, &self.reader, limit, max_distance)
        })
    }

    pub fn short_term_group_pull(&self, caller: &Pen, limit: usize) -> Result<GroupPull> {
        let max_distance = self.default_max_distance();
        let reader = Reader::pen(caller)
            .in_tree(&self.conn)
            .with_borrowed(&self.conn);
        self.encoder.with_optional(|embedder, embedder_error| {
            consolidator::group_pull_with(
                &self.conn,
                embedder,
                embedder_error.as_deref(),
                &reader,
                caller,
                limit,
                max_distance,
            )
        })
    }

    pub fn short_term_group(&self, group_id: &str) -> Result<Vec<Item>> {
        consolidator::group(&self.conn, &self.reader, group_id)
    }

    pub fn short_term_receipt(&self, caller: &Pen, input: &ReceiptInput<'_>) -> Result<Receipt> {
        consolidator::receipt(&self.conn, caller, input)
    }

    pub fn short_term_forget(
        &self,
        caller: &Pen,
        id: i64,
        receipt: Option<&str>,
    ) -> Result<ForgetExecution> {
        consolidator::execute_forget(&self.conn, caller, id, receipt)
    }

    pub fn short_term_list(&self, status: Option<&str>, limit: usize) -> Result<Vec<Item>> {
        consolidator::list(&self.conn, &self.reader, status, limit)
    }

    pub fn split_memory(
        &self,
        source: &Key,
        parts: Vec<SplitPart>,
        acted_by: Option<&Pen>,
    ) -> Result<SplitOutcome> {
        consolidator::split(&self.conn, source, parts, acted_by)
    }

    pub fn rebalance_memory(
        &self,
        from: &Key,
        to: &Key,
        fact: &str,
        acted_by: Option<&Pen>,
    ) -> Result<RebalanceOutcome> {
        consolidator::rebalance(&self.conn, from, to, fact, acted_by)
    }

    pub fn short_term_neighbours(&self, id: i64, limit: usize) -> Result<Neighbours> {
        let max_distance = self.default_max_distance();
        self.encoder.with(|embedder| {
            consolidator::neighbours(
                &self.conn,
                Some(embedder),
                &self.reader,
                id,
                limit,
                max_distance,
            )
        })
    }
}
