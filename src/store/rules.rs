use super::pen_life::may_act_as;
use super::{Memory, Patch, guard_protected};
use super::{key, may_read_audience, pen, shape};
use crate::error::{Error, Result};
use crate::names::Pen;
use rusqlite::{Connection, OptionalExtension, params};

/// A rule's position relative to `may_write`, the one boundary in the pipeline.
/// `Pre` rules read only the patch; the boundary authorises the caller; `Post`
/// rules may read the stored row. The runner asserts the list never goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Pre,
    Post,
}

pub(crate) struct WriteCtx<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) patch: &'a Patch,
    pub(crate) key: &'a str,
    pub(crate) existing: Option<&'a Memory>,
    pub(crate) was_tags: &'a [String],
    pub(crate) writer: Option<&'a Pen>,
    /// The composed document, present for Post rules only. It is a pure
    /// function of `existing` and `patch` (already validated), so a Post rule
    /// still decides from the same two inputs rather than from database reads.
    pub(crate) next: Option<&'a Memory>,
}

pub(crate) struct Rule {
    pub(crate) name: &'static str,
    pub(crate) why: &'static str,
    pub(crate) phase: Phase,
    pub(crate) run: fn(&WriteCtx<'_>) -> Result<()>,
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rule").field("name", &self.name).finish()
    }
}

pub(crate) static RULES: &[Rule] = &[
    Rule {
        name: "shape",
        why: "★ THE DOOR THAT STOPS THE TAP (#217). A body whose SHAPE is a run record is refused, \
              and the refusal names the verb and arguments it inferred. `force: true` writes it \
              anyway: an agent that read the refusal may still be right.",
        phase: Phase::Pre,
        run: shape_gate,
    },
    Rule {
        name: "dated-key",
        why: "★ A KEY IS A STABLE ADDRESS, AND A DATED KEY IS AN OCCURRENCE WEARING A MEMORY'S \
              ADDRESS (#340). Refuse an ISO date in a NEW key, naming the undated key + date in \
              body/source, `record_append` for an occurrence, and `memory_merge` for an existing \
              dated claim. Create-only: an existing legacy dated row can still be patched.",
        phase: Phase::Pre,
        run: dated_key_gate,
    },
    Rule {
        name: "occurrence-key",
        why: "A COMPACT-TIMESTAMPED OCCURRENCE KEY IS AN OCCURRENCE WEARING A MEMORY'S ADDRESS (measured 2026-12-22: 24 handoff-/result- rows, ~52 KB in one day). The dated-key gate matches an ISO date only; handoff-YYYYMMDD-HHMMSS-..., failed-handoff-..., result-... carry the timestamp without dashes and walked past it. Refuse a NEW key in those families, naming record_append and force: true. Create-only: a legacy row stays patchable.",
        phase: Phase::Pre,
        run: occurrence_key_gate,
    },
    Rule {
        name: "banner",
        why: "★ A ROW THAT OPENS `SUPERSEDED` IS AN ANNOTATED WRONG ANSWER, NOT A SUPERSEDED ONE \
              (#257). Search quotes an excerpt, so the banner is the one part of the body no reader \
              ever sees. The refusal names the process — delete the row, name its key by PLAIN \
              name in the good row — because a `[[wikilink]]` to a deleted row is a dangling edge. \
              `force: true` writes it anyway: prose can legitimately open with one of those words. \
              ★ It gates the STATE, not the verb that usually produces it (#269 review): a PATCH \
              that INTRODUCES a banner is refused too, because create-then-patch walked the \
              create-only version of this rule in one call, and a row that already carries one can \
              still be patched, including to remove it.",
        phase: Phase::Pre,
        run: banner_gate,
    },
    Rule {
        name: "contradiction",
        why: "★ TWO INSTRUCTIONS THAT CONTRADICT ARE REFUSED, NOT RESOLVED (#189 D5). `private` \
              derives an audience from the proven pen; an explicit `audience` names others. Keeping \
              one and dropping the other silently made a row invisible to the pen that wrote it. \
              Only `private: true` contradicts an audience: `private: false` says \"not private\", \
              and any audience satisfies that.",
        phase: Phase::Pre,
        run: contradiction_gate,
    },
    Rule {
        name: "actor-not-credit",
        why: "★ `private` AND `as:` CONTRADICT (hostile review of #195, round 3). `private: true` \
              addresses the row to the pen that ACTS; `as:` credits a different pen. Both cannot be \
              true, and the failure was ugly rather than refused: the CREDITED pen could no longer \
              read words it was credited for. Like the rule above, this reads only the patch.",
        phase: Phase::Pre,
        run: actor_not_credit_gate,
    },
    // ─── boundary: may_write runs once between the phases ───
    Rule {
        name: "protected",
        why: "A `protected` memory is writable only under a live lease on its own key, and a write \
              that would ADD or REMOVE the tag passes the same gate — so a stranger can neither \
              ratchet a memory shut nor quietly unlock one.",
        phase: Phase::Post,
        run: protected_gate,
    },
    Rule {
        name: "audience",
        why: "The audience is a boundary, not a preference, and boundaries are not editable by the \
              party they exclude. This must come after `protected` and after authority, or a pen \
              that cannot read a row can learn it is private by being told so.",
        phase: Phase::Post,
        run: audience_gate,
    },
    Rule {
        name: "field",
        why: "★ AN EMPTY FIELD IS AN INSTRUCTION, NOT AN ERASURE. A patch that would leave a stored \
              title or body blank is refused rather than written: \"empty\" here means the caller \
              named the field and gave it nothing. It reads the row because a patch may omit a \
              field to keep the stored one — which is why it is POST, not PRE.",
        phase: Phase::Post,
        run: field_gate,
    },
    Rule {
        name: "credit",
        why: "★ CREDITING ANOTHER PEN IS NAMING, NOT INHERITING (#195): `as: <pen>` writes another \
              pen's words, so the acting pen must be that pen's ancestor (`may_act_as`). This is \
              authority after the boundary, stated once instead of twice in the two add paths.",
        phase: Phase::Post,
        run: credit_gate,
    },
    Rule {
        name: "addressed-author",
        why: "★ A ROW ADDRESSED TO OTHERS MUST HAVE AN AUTHOR WHO CAN READ IT. An attributable \
              audience needs an author named, not anonymous on a new row, and included in that \
              audience; otherwise nobody who answers for the row can read it. It reads the \
              stored row and the composed document so the message can say WAS ALREADY vs WOULD BE.",
        phase: Phase::Post,
        run: addressed_author_gate,
    },
    Rule {
        name: "allusion",
        why: "★ A NOTE MAY NAME ONLY A NOTE AT LEAST AS VISIBLE TO ITS READERS: the referrer's \
              audience must be contained in the target's, or the token discloses the target's \
              existence to someone who cannot read it. Existing legacy violations stay writable \
              until `ellmephant repair --apply` removes them; new violations are refused.",
        phase: Phase::Post,
        run: allusion_gate,
    },
];

/// Run the rules of one phase in the declared order. The order itself is
/// asserted here, once, so a future rule inserted in the wrong phase fails a
/// test instead of becoming a review catch.
pub(crate) fn run(phase: Phase, ctx: &WriteCtx<'_>) -> Result<()> {
    assert_phase_order();
    for rule in RULES.iter().filter(|rule| rule.phase == phase) {
        if let Err(e) = (rule.run)(ctx) {
            tracing::debug!(
                rule = rule.name,
                why = rule.why,
                "a write rule refused; the ORDER of these lists is part of the law (#238)"
            );
            return Err(e);
        }
    }
    Ok(())
}

fn assert_phase_order() {
    let mut seen_post = false;
    for rule in RULES {
        match rule.phase {
            Phase::Pre => assert!(
                !seen_post,
                "`{}` is a Pre rule after a Post rule — the phase list stopped being ordered",
                rule.name
            ),
            Phase::Post => seen_post = true,
        }
    }
}

pub(in crate::store) fn check_addressed_author(
    conn: &Connection,
    key: &str,
    next: &Memory,
    existing: Option<&Memory>,
) -> Result<()> {
    let stored_audience = existing.map(|old| &old.audience);
    let stored_author = existing.and_then(|old| old.asserted_by.as_ref());
    addressed_author(conn, key, next, stored_audience, stored_author)
}

fn addressed_author_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    let next = ctx
        .next
        .expect("the composed document is built before Post rules");
    check_addressed_author(ctx.conn, ctx.key, next, ctx.existing)
}

fn allusion_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    let next = ctx
        .next
        .expect("the composed document is built before Post rules");
    super::allusion::guard_allusion(
        ctx.conn,
        ctx.key,
        &next.audience,
        &next.body,
        ctx.existing.map(|old| (&old.audience, old.body.as_str())),
    )
}

fn credit_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    match (ctx.patch.asserted_by.as_ref(), ctx.patch.acted_by.as_ref()) {
        (Some(credited), Some(proven)) if credited != proven => {
            may_act_as(ctx.conn, proven, credited)
        }
        _ => Ok(()),
    }
}

fn shape_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    if let Some(hint) = ctx
        .patch
        .body
        .as_deref()
        .filter(|_| !ctx.patch.force)
        .and_then(|body| shape::record_hint(body, ctx.key))
    {
        return Err(Error::Invalid(shape::refusal(&hint, ctx.key)));
    }
    Ok(())
}

fn dated_key_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    if ctx.patch.force || ctx.existing.is_some() {
        return Ok(());
    }
    if let Some(date) = key::date_in_key(ctx.key) {
        return Err(Error::Invalid(key::refusal(ctx.key, date)));
    }
    Ok(())
}

fn occurrence_key_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    if ctx.patch.force || ctx.existing.is_some() {
        return Ok(());
    }
    if let Some(family) = key::occurrence_in_key(ctx.key) {
        return Err(Error::Invalid(key::occurrence_refusal(ctx.key, family)));
    }
    Ok(())
}

/// #257 / #269 review. The rule protects a STATE — "no row in the store is a banner" — and a
/// state is reachable by more than one verb. Keyed on `existing.is_some()` it refused a bannered
/// CREATE and then wrote the same banner one call later through an upsert on the key it had just
/// created. So the question asked here is the INTERESTING one: does this patch INTRODUCE a banner?
///
/// ★ INTRODUCTION, not presence. A row that already carries a banner may still be patched —
/// including patched to REMOVE it — because forcing every writer of an existing bannered row to
/// pass `force: true` would keep the annotation alive. A clean row cannot become an annotated
/// wrong answer in one call.
fn banner_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    if ctx.patch.force {
        return Ok(());
    }
    let Some(word) = ctx.patch.body.as_deref().and_then(super::banner::word) else {
        return Ok(());
    };
    let already = ctx
        .existing
        .and_then(|old| super::banner::word(&old.body))
        .is_some();
    if already {
        return Ok(());
    }
    Err(Error::Invalid(super::banner::refusal(word, ctx.key)))
}

fn contradiction_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    if ctx.patch.private == Some(true) && ctx.patch.audience.is_some() {
        return Err(Error::Invalid(
            "`private: true` and `audience` contradict each other: private addresses the row to the \
             writing pen ALONE, audience names other pens. Pass one. To address several pens INCLUDING \
             yourself, use `audience: \"pen:<you>,pen:<other>\"` and no `private`; `private: false` \
             needs no audience, and any audience satisfies it."
                .into(),
        ));
    }
    Ok(())
}

fn actor_not_credit_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    match (
        ctx.patch.private,
        ctx.patch.asserted_by.as_ref(),
        ctx.patch.acted_by.as_ref(),
    ) {
        (Some(true), Some(credited), Some(actor)) if !credited.is(actor.as_str()) => {
            Err(Error::Invalid(
                "`private: true` addresses the row to the pen that ACTS, and `as:` credits a \
                 different pen — they contradict each other. Pass an explicit `audience` (e.g. \
                 `pen:<you>,pen:<them>`) if the row is for both, or drop one of them."
                    .into(),
            ))
        }
        _ => Ok(()),
    }
}

fn protected_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    guard_protected(ctx.conn, ctx.key, ctx.was_tags, ctx.patch, ctx.writer)
}

fn answers_for(conn: &Connection, key: &str, caller: Option<&Pen>) -> Result<bool> {
    let Some(caller) = caller else {
        return Ok(false);
    };
    let owner: Option<Option<i64>> = conn
        .query_row(
            "SELECT owner FROM memory WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(Some(owner_id)) = owner else {
        return Ok(false);
    };
    let Some(caller_exact) = pen::id(conn, caller)? else {
        return Ok(false);
    };
    Ok(caller_exact == owner_id || pen::owner(conn, Some(caller))? == Some(owner_id))
}

fn audience_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    let Some(old) = ctx.existing else {
        return Ok(());
    };
    if old.audience.is_public() {
        return Ok(());
    }
    if ctx.patch.private.is_none() && ctx.patch.audience.is_none() {
        return Ok(());
    }
    if answers_for(ctx.conn, &old.key, ctx.writer)? {
        return Ok(());
    }
    if ctx
        .writer
        .is_some_and(|writer| old.audience.addresses(writer))
    {
        return Ok(());
    }
    let unchanged = ctx
        .patch
        .audience
        .as_ref()
        .is_some_and(|next| next.same(&old.audience));
    if unchanged {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "`{}` is private to another pen: its audience is not yours to change. A row you cannot read \
         is not a row you may publish.",
        old.key
    )))
}

/// The three refusal cases are one table: the same addressed audience must
/// name an author, may not let a new row claim the anonymous exemption, and
/// must include that author in readable terms.
fn addressed_author(
    conn: &Connection,
    key: &str,
    mem: &Memory,
    stored_audience: Option<&crate::names::Audience>,
    stored_author: Option<&Pen>,
) -> Result<()> {
    let addressed = !mem.audience.is_public();
    if !addressed {
        return Ok(());
    }
    let is_anonymous =
        |a: &str| a.trim().is_empty() || a.eq_ignore_ascii_case(crate::identity::ANONYMOUS);
    let legacy_unattributed = stored_author.is_some_and(|a| is_anonymous(a.as_str()));
    let author_pen = mem.asserted_by.as_ref();
    let author = author_pen
        .map(|a| a.as_str().trim())
        .filter(|a| !a.is_empty());

    enum Case {
        NoAuthor,
        AnonymousNew,
        AuthorExcluded,
    }
    let case = match author {
        None => Case::NoAuthor,
        Some(a) if is_anonymous(a) && !legacy_unattributed => Case::AnonymousNew,
        Some(_) if may_read_or_legacy(conn, author_pen, legacy_unattributed, &mem.audience)? => {
            return Ok(());
        }
        Some(_) => Case::AuthorExcluded,
    };
    match case {
        Case::NoAuthor => Err(Error::Invalid(format!(
            "`{}` is addressed to others but names no author. An unattributed row has nobody to read \
             it, and the store's own default (`anonymous`) would make it the exact state the audience \
             rule exists to prevent. Name the pen that writes it, or pass `as: <pen>`.",
            key
        ))),
        Case::AnonymousNew => Err(Error::Invalid(format!(
            "`{}` would be addressed to others only while its author claims to be unattributed \
             (`{}`). An unattributed row has nobody to read it: name the pen that writes it, or pass \
             `as: <pen>` so the row is theirs.",
            key,
            mem.asserted_by.as_deref().unwrap_or("")
        ))),
        Case::AuthorExcluded => {
            let author = author.unwrap_or_default();
            let was_trapped = stored_audience
                .map(|old| {
                    may_read_audience(conn, author_pen.unwrap(), old).map(|readable| !readable)
                })
                .transpose()?
                .unwrap_or(false);
            let audience_changed = !stored_audience.is_some_and(|old| old.same(&mem.audience));
            Err(Error::Invalid(format!(
                "`{}` {} invisible to its own author: the audience is `{}` and does not include \
                 `{author}`. {}\n\nAdd `pen:{author}` — or `subtree:<one of {author}'s ancestors>` if \
                 it is for a branch — or make it `public`. If this is genuinely a note FOR someone else \
                 and not for you, credit them (`as: <pen>`) so the row is \
                 theirs and the rule has an author who can read it. A row may be addressed to others; \
                 it may not be addressed to others ONLY, because then nobody who answers for it can \
                 read it.",
                key,
                if was_trapped {
                    "IS ALREADY"
                } else {
                    "would be"
                },
                mem.audience,
                if was_trapped && audience_changed {
                    "The row was already unreadable to the pen that wrote it; this write changes the \
                     audience, but the new one excludes the author too."
                } else if was_trapped {
                    "This write did not create that state — the row was already unreadable to the pen \
                     that wrote it, and this write does not change the audience."
                } else if audience_changed {
                    "This write changes the audience, and the new one excludes its author."
                } else {
                    ""
                }
            )))
        }
    }
}

fn may_read_or_legacy(
    conn: &Connection,
    author: Option<&Pen>,
    legacy_unattributed: bool,
    audience: &crate::names::Audience,
) -> Result<bool> {
    let Some(author) = author else {
        return Ok(false);
    };
    let is_anonymous =
        |a: &str| a.trim().is_empty() || a.eq_ignore_ascii_case(crate::identity::ANONYMOUS);
    if is_anonymous(author.as_str()) && legacy_unattributed {
        return Ok(true);
    }
    may_read_audience(conn, author, audience)
}

fn field_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    let (title, body) = match ctx.existing {
        Some(old) => (
            ctx.patch.title.clone().unwrap_or_else(|| old.title.clone()),
            ctx.patch.body.clone().unwrap_or_else(|| old.body.clone()),
        ),
        None => (
            ctx.patch.title.clone().unwrap_or_default(),
            ctx.patch.body.clone().unwrap_or_default(),
        ),
    };
    if ctx.existing.is_some() {
        if title.trim().is_empty() {
            return Err(Error::Invalid(
                "`title` cannot be empty; omit it to leave the stored title alone".into(),
            ));
        }
        if body.trim().is_empty() {
            return Err(Error::Invalid(
                "`body` cannot be empty; omit it to leave the stored body alone".into(),
            ));
        }
        return Ok(());
    }
    if title.trim().is_empty() || body.trim().is_empty() {
        return Err(Error::Invalid(
            "a new memory needs both a `title` and a `body`; an existing key can be patched \
             field by field"
                .into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(phase: Phase) -> Vec<&'static str> {
        RULES
            .iter()
            .filter(|r| r.phase == phase)
            .map(|r| r.name)
            .collect()
    }

    #[test]
    fn the_lists_are_in_the_documented_order() {
        assert_phase_order();
        assert_eq!(
            names(Phase::Pre),
            vec![
                "shape",
                "dated-key",
                "occurrence-key",
                "banner",
                "contradiction",
                "actor-not-credit"
            ]
        );
        assert_eq!(
            names(Phase::Post),
            vec![
                "protected",
                "audience",
                "field",
                "credit",
                "addressed-author",
                "allusion"
            ]
        );
    }

    #[test]
    fn no_rule_appears_twice() {
        for (i, rule) in RULES.iter().enumerate() {
            for other in &RULES[i + 1..] {
                assert!(
                    rule.name != other.name,
                    "`{}` appears twice, so the phase split is not a split",
                    rule.name
                );
            }
        }
    }

    #[test]
    fn every_rule_says_why_it_exists() {
        for rule in RULES {
            assert!(
                rule.why.len() > 40,
                "`{}` has no real rationale — a later reader will not know whether it may move it",
                rule.name
            );
        }
    }
}
