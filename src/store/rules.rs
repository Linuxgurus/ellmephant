use super::pen_life::may_act_as;
use super::{Memory, Patch, guard_protected};
use super::{key, shape};
use crate::error::{Error, Result};
use crate::names::Pen;
use rusqlite::Connection;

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
              name in the good row — and links use judged `memory_relate` edges, never prose \
              `[[key]]` tokens. \
              `force: true` writes it anyway: prose can legitimately open with one of those words. \
              ★ It gates the STATE, not the verb that usually produces it (#269 review): a PATCH \
              that INTRODUCES a banner is refused too, because create-then-patch walked the \
              create-only version of this rule in one call, and a row that already carries one can \
              still be patched, including to remove it.",
        phase: Phase::Pre,
        run: banner_gate,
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

fn protected_gate(ctx: &WriteCtx<'_>) -> Result<()> {
    guard_protected(ctx.conn, ctx.key, ctx.was_tags, ctx.patch, ctx.writer)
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
            vec!["shape", "dated-key", "occurrence-key", "banner"]
        );
        assert_eq!(names(Phase::Post), vec!["protected", "field", "credit"]);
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
