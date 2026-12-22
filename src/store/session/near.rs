use super::*;

impl Session {
    pub fn near_for_key(&self, key: &Key) -> Result<Vec<store::near::Near>> {
        let Some(mem) = store::get(&self.conn, key)? else {
            return Ok(Vec::new());
        };
        let now = store::clock::now(&self.conn)?;
        if !self
            .reader
            .sees_live(&mem.audience, mem.keep_until.as_deref(), &now)
        {
            return Ok(Vec::new());
        }
        let doc = crate::embed::projection::embed_document(key.as_str(), &mem.title, &mem.body);
        let vector = match self.encoder.with(|e| e.embed_one(&doc)) {
            Ok(vector) => vector,
            Err(err) => {
                tracing::warn!(key = %key, error = %err, "near receipt: embed failed; omitting");
                return Ok(Vec::new());
            }
        };
        store::near::neighbours(&self.conn, &self.reader, &vector, key.as_str())
    }
}
