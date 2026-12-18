use super::Session;
use crate::error::Result;
use crate::store::record;

impl Session {
    pub fn record_append(&self, rec: &record::NewRecord<'_>) -> Result<(i64, bool)> {
        let now = record::now(&self.conn)?;
        record::append(&self.conn, rec, &now)
    }

    pub fn record_observe(&self, obs: &record::Observation<'_>) -> Result<(i64, bool)> {
        let now = record::now(&self.conn)?;
        record::observe(&self.conn, obs, &now)
    }

    pub fn record_close(&self, trace: &str, summary: &str, actor: Option<&str>) -> Result<i64> {
        let now = record::now(&self.conn)?;
        record::close(&self.conn, trace, summary, actor, &now)
    }

    pub fn record_list(&self, filter: &record::Filter<'_>) -> Result<Vec<record::Record>> {
        let now = record::now(&self.conn)?;
        record::list(&self.conn, filter, &now)
    }

    pub fn record_search(
        &self,
        query: &str,
        limit: i64,
        include_detail: bool,
        include_expired: bool,
    ) -> Result<Vec<record::Record>> {
        let now = record::now(&self.conn)?;
        record::search(
            &self.conn,
            query,
            limit,
            include_detail,
            include_expired,
            &now,
        )
    }

    pub fn record_latest(
        &self,
        source: Option<&str>,
        subject: Option<&str>,
        limit: i64,
    ) -> Result<Vec<record::Record>> {
        let now = record::now(&self.conn)?;
        record::latest(&self.conn, source, subject, limit, &now)
    }

    pub fn record_digest(&self, limit: i64, hold_secs: i64) -> Result<record::DigestReport> {
        let now = record::now(&self.conn)?;
        record::digest(&self.conn, limit, hold_secs, &now)
    }

    pub fn record_prune(&self, apply: bool) -> Result<(usize, Vec<(String, i64)>)> {
        let now = record::now(&self.conn)?;
        record::prune(&self.conn, apply, &now)
    }
}
