use std::collections::HashSet;

use super::Session;
use crate::error::Result;
use crate::names::Pen;
use crate::search::{Bundle, Query};
use crate::store;
use crate::store::short_term;

impl Session {
    pub fn claim_short_term(&self, id: i64) -> Result<Option<store::short_term_vec::Pending>> {
        store::short_term_vec::claim(&self.conn, id)
    }

    pub fn settle_short_term(
        &self,
        pending: &store::short_term_vec::Pending,
        vector: &[f32],
    ) -> Result<bool> {
        store::short_term_vec::settle(&self.conn, pending, vector)
    }

    pub fn short_term_semantic(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<store::short_term_vec::ShortTermItem>> {
        self.encoder
            .with(|e| store::short_term_vec::short_term_semantic(&self.conn, e, query, limit))
    }

    pub(super) fn reminisce_short_term(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<store::reminisce::ShortTermItem>> {
        let mut items = store::reminisce::short_term(&self.conn, query, limit)?;
        if items.len() >= limit {
            return Ok(items);
        }
        let semantic = self.short_term_semantic(query, limit)?;
        let mut seen: HashSet<i64> = items.iter().map(|item| item.id).collect();
        for item in semantic {
            if items.len() >= limit {
                break;
            }
            if seen.insert(item.id) {
                items.push(item);
            }
        }
        Ok(items)
    }

    pub fn search_with_short_term(
        &self,
        q: &Query,
    ) -> Result<(Bundle, Option<store::reminisce::ShortTermLeg>)> {
        let bundle = self.search(q)?;
        let Some(text) = q
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            return Ok((bundle, None));
        };
        if q.key.is_some() {
            return Ok((bundle, None));
        }
        let limit = q.k.clamp(1, store::reminisce::DEFAULT_LIMIT);
        let leg = match self.reminisce_short_term(text, limit) {
            Ok(items) => store::reminisce::ShortTermLeg { items, error: None },
            Err(error) => store::reminisce::ShortTermLeg {
                items: Vec::new(),
                error: Some(format!("short-term lookup failed: {error}")),
            },
        };
        if leg.items.is_empty() && leg.error.is_none() {
            return Ok((bundle, None));
        }
        Ok((bundle, Some(leg)))
    }
}

impl Session {
    pub fn learn(
        &self,
        subject_key: &str,
        facts: &[String],
        tags: &[String],
        affects: &[String],
        pen: &Pen,
        expiration: Option<&str>,
    ) -> Result<Vec<i64>> {
        short_term::learn(
            &self.conn,
            subject_key,
            facts,
            tags,
            affects,
            pen,
            expiration,
        )
    }

    pub fn forget(&self, information: &str, pen: &Pen) -> Result<short_term::ForgetQueued> {
        short_term::forget(&self.conn, information, pen)
    }

    pub fn short_term_report(&self, days: i64, sample_limit: usize) -> Result<short_term::Report> {
        short_term::report(&self.conn, days, sample_limit)
    }
}
