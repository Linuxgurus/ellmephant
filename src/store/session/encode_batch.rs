use super::Session;
use crate::error::Result;
use crate::store::encode;

impl Session {
    pub fn claim_encode_batch(
        &self,
        skip: &std::collections::HashSet<String>,
        limit: usize,
    ) -> Result<Vec<encode::Claim>> {
        encode::claim_batch(&self.conn, skip, limit)
    }
}
