use super::Session;
use crate::error::Result;
use crate::names::{Key, Pen};
use crate::store::subject::{admin, filing};
use crate::store::{Patch, encode};

impl Session {
    pub fn subject_merge(
        &self,
        caller: &Pen,
        from: &[String],
        into: &str,
    ) -> Result<admin::MergeOutcome> {
        admin::merge(&self.conn, from, into, Some(caller))
    }

    pub fn subject_split(
        &self,
        caller: &Pen,
        key: &str,
        new_key: &str,
        keys: &[Key],
    ) -> Result<admin::SplitOutcome> {
        admin::split(&self.conn, key, new_key, keys, Some(caller))
    }

    pub fn subject_match(&self, req: filing::Request) -> Result<filing::Match> {
        self.encoder
            .with_optional(|embedder, _err| filing::match_request(&self.conn, embedder, &req))
    }

    pub fn sync_embed_memory(&self, key: &Key) -> Result<Vec<f32>> {
        let mem = self.show(key)?;
        self.encoder.with(|embedder| {
            encode::encode_memory_now(&self.conn, embedder, key.as_str(), &mem.title, &mem.body)
        })
    }

    pub fn file_memory(
        &self,
        patch: &Patch,
        req: &filing::Request,
        actor: Option<&Pen>,
    ) -> Result<crate::store::MergeOutcome> {
        let mut req = req.clone();
        if req
            .subject_key
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            req.subject_key = patch.subject_key.clone();
        }
        let mut patch = patch.clone();
        self.encoder.with_optional(|embedder, _err| {
            let mut matched = filing::filing_decision(&self.conn, embedder, &req)?;
            if let Some(id) = matched.chosen_id {
                patch.subject_id = Some(id);
                patch.subject_key = None;
            } else if !matched.chosen_key.is_empty() {
                patch.subject_key = Some(matched.chosen_key.clone());
                patch.subject_id = None;
            } else {
                patch.subject_key = None;
                patch.subject_id = None;
            }
            let mut out = crate::store::merge(&self.conn, &patch)?;
            if out.conflict.is_some() {
                out.subject_match = Some(matched);
                return Ok(out);
            }
            let key = out.key.clone();
            if let Some(embedder) = embedder {
                let mem = self.show(&key)?;
                let vector = encode::encode_memory_now(
                    &self.conn,
                    embedder,
                    key.as_str(),
                    &mem.title,
                    &mem.body,
                )?;
                out.queued = false;
                out.embedding = Some(vector);
            }
            if let Some(chosen) = out.subject_key.clone() {
                matched.chosen_key = chosen;
            }
            matched.chosen_id = out.subject_id;
            let chosen = out
                .subject_key
                .clone()
                .unwrap_or_else(|| matched.chosen_key.clone());
            filing::record_audit(
                &self.conn,
                &matched,
                out.subject_id,
                &chosen,
                out.subject_created,
                actor.or(patch.acted_by.as_ref()),
            )?;
            out.subject_match = Some(matched);
            Ok(out)
        })
    }
}
