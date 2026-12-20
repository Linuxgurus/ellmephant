use super::Session;
use crate::error::Result;
use crate::names::Pen;
use crate::store::consolidator::{self, Item, Neighbours, Receipt, ReceiptInput};

impl Session {
    pub fn short_term_claim(&self, caller: &Pen) -> Result<Option<Item>> {
        consolidator::claim(&self.conn, caller)
    }

    pub fn short_term_receipt(&self, caller: &Pen, input: &ReceiptInput<'_>) -> Result<Receipt> {
        consolidator::receipt(&self.conn, caller, input)
    }

    pub fn short_term_list(&self, status: Option<&str>, limit: usize) -> Result<Vec<Item>> {
        consolidator::list(&self.conn, &self.reader, status, limit)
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
