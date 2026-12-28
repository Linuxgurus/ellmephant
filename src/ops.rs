use crate::error::Result;
use crate::names::{Key, Pen};
use crate::store::session::Session;
use crate::store::{MergeOutcome, Patch};

pub struct Upsert {
    pub patch: Patch,
    pub credit: Option<Pen>,
}

pub struct Filing {
    pub patch: Patch,
    pub credit: Option<Pen>,
    pub request: crate::store::subject::filing::Request,
}

pub fn memory_upsert(session: &Session, caller: &Pen, cmd: Upsert) -> Result<MergeOutcome> {
    let mut patch = cmd.patch;
    let credited = cmd.credit.filter(|credit| credit != caller);
    patch.key = patch.key.map(|key| crate::names::Key::slug(key.as_str()));
    patch.asserted_by = Some(credited.clone().unwrap_or_else(|| caller.clone()));
    patch.acted_by = Some(caller.clone());
    if let Some(credit) = &credited {
        session.may_act_as(caller, credit)?;
    }
    session.memory_merge(&patch)
}

pub fn subject_filing(session: &Session, caller: &Pen, cmd: Filing) -> Result<MergeOutcome> {
    let mut patch = cmd.patch;
    patch.key = patch.key.map(|key| crate::names::Key::slug(key.as_str()));
    let credited = cmd.credit.filter(|credit| credit != caller);
    patch.asserted_by = Some(credited.clone().unwrap_or_else(|| caller.clone()));
    patch.acted_by = Some(caller.clone());
    if let Some(credit) = &credited {
        session.may_act_as(caller, credit)?;
    }
    session.file_memory(&patch, &cmd.request, Some(caller))
}

pub fn subject_merge(
    session: &Session,
    caller: &Pen,
    from: &[String],
    into: &str,
) -> Result<crate::store::subject::admin::MergeOutcome> {
    session.subject_merge(caller, from, into)
}

pub fn subject_split(
    session: &Session,
    caller: &Pen,
    key: &str,
    new_key: &str,
    keys: &[Key],
) -> Result<crate::store::subject::admin::SplitOutcome> {
    session.subject_split(caller, key, new_key, keys)
}

pub fn memory_delete(session: &Session, caller: &Pen, key: &Key) -> Result<Option<i64>> {
    if !session.rm(key, Some(caller))? {
        return Ok(None);
    }
    Ok(Some(session.version_count(key)?))
}

pub fn memory_append(
    session: &Session,
    caller: &Pen,
    key: &Key,
    line: &str,
    force: bool,
) -> Result<crate::store::append::Appended> {
    session.append(key, line, Some(caller), force)
}

pub fn memory_merge(
    session: &Session,
    caller: &Pen,
    from: &Key,
    into: &Key,
) -> Result<crate::store::links::MergeInto> {
    session.merge_into(from, into, Some(caller))
}

pub fn memory_fold(
    session: &Session,
    caller: &Pen,
    from: &Key,
    into: &Key,
) -> Result<crate::store::links::FoldOutcome> {
    session.fold_into(from, into, Some(caller))
}

pub fn memory_split(
    session: &Session,
    caller: &Pen,
    source: &Key,
    parts: Vec<crate::store::consolidator::SplitPart>,
) -> Result<crate::store::consolidator::SplitOutcome> {
    session.split_memory(source, parts, Some(caller))
}

pub fn memory_rebalance(
    session: &Session,
    caller: &Pen,
    from: &Key,
    to: &Key,
    fact: &str,
) -> Result<crate::store::consolidator::RebalanceOutcome> {
    session.rebalance_memory(from, to, fact, Some(caller))
}

pub fn memory_tags_merge(
    session: &Session,
    caller: &Pen,
    from: &str,
    to: &str,
    dry_run: bool,
) -> Result<crate::store::tags::MergeReport> {
    session.tags_merge(caller, from, to, dry_run)
}

pub fn memory_rename(
    session: &Session,
    caller: &Pen,
    key: &Key,
    new_key: &Key,
) -> Result<crate::store::links::RenameOutcome> {
    session.rename_memory(caller, key, new_key)
}

pub struct MailGrant {
    pub grantor: String,
    pub surrogate: String,
    pub scopes: String,
    pub expires_at: Option<String>,
    pub note: Option<String>,
}

/// Lend a pen's OWN name for mail. A pen may grant its own name and no other: the grant is the
/// grantor's to give, and `mail_grant` alone has no caller to compare against.
pub fn mail_surrogate_grant(
    session: &Session,
    caller: &Pen,
    grant: MailGrant,
) -> Result<crate::store::mail::Surrogate> {
    if !caller.is(grant.grantor.trim()) {
        return Err(crate::error::Error::Forbidden(format!(
            "`{}` may grant its OWN name only; `{}` must grant itself",
            caller.as_str(),
            grant.grantor
        )));
    }
    let grantor = Pen::new(&grant.grantor)?;
    let surrogate = Pen::new(&grant.surrogate)?;
    session.mail_grant(
        &grantor,
        &surrogate,
        &grant.scopes,
        grant.expires_at.as_deref(),
        grant.note.as_deref(),
    )
}

/// Take back a grant. Only the grantor may revoke, for the same reason only the grantor may
/// grant: the name lent is the caller's own.
pub fn mail_surrogate_revoke(
    session: &Session,
    caller: &Pen,
    grantor: &str,
    surrogate: &str,
) -> Result<usize> {
    if !caller.is(grantor.trim()) {
        return Err(crate::error::Error::Forbidden(format!(
            "`{}` may revoke its OWN grants only",
            caller.as_str()
        )));
    }
    let grantor = Pen::new(grantor)?;
    let surrogate = Pen::new(surrogate)?;
    session.mail_revoke(&grantor, &surrogate)
}
