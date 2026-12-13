# Style: the written smart-caveman ruler

**Status:** spec, 2026-12-13, issue
[#274](https://git.vn.linuxguru.net/soma/ellmephant/issues/274). The ruler is implemented in
`src/store/style.rs` and exposed twice: as an advisory `style` on `memory_upsert` / `memory_append`,
and as the finder `memory_style`. This document owns the number until the store row
`smart-caveman-style` (`style::SPEC`) exists; that row is the store operator's to write.

The store has told writers "write in smart-caveman" since it could write. It never said what that
means, so two reasonable readers disagreed. These are the rules, the tests, and the exceptions.

## The three rules

A body is nominated when **any** rule fires. Nothing else nominates it.

| rule | test | why |
| --- | --- | --- |
| `glue` | stopword tokens ÷ all tokens **> 0.30**, judged only from **40 tokens** up | the "small words out" claim, measured |
| `filler` | **2 or more** hedge phrases: `in order to`, `it is important`, `note that`, `the fact that`, `very`, `really`, `quite`, `simply`, `just` | padding that carries no fact |
| `markup` | a markdown ATX header (`#` to `######`, then a space — a bare `#318` issue reference is not one), or `**` in the body | the body is facts, not a document. Bold is soft evidence; a header is hard |

Precise counting:

- `tokens` is every token outside blockquotes, **code spans and `[[links]]` included**; `prose` is
  the tokens left after both are stripped. `stopwords` are counted in `prose` only. So evidence
  dilutes glue instead of inflating it.
- `stopwords` are the **droppable** closed class: pronouns, auxiliaries, conjunctions, quantifiers,
  hedges. Articles (`a`, `an`, `the`) and prepositions (`of`, `to`, `in`, ...) are **not**
  stopwords. English grammar requires them; a terse register keeps them and drops the scaffolding
  around them. Counting articles would nominate the doctrine rows themselves.
- glue is judged only once a body carries 40 tokens. A shorter body is a label, not prose, and its
  ratio is noise.
- `glue` is rounded to three places before it is compared *and* reported, so the number in the
  reply can never read `0.3` while firing at `> 0.30`.

The threshold was calibrated on 2026-12-13 against the store's own doctrine rows, measured with
this exact ruler: `memory-writing-doctrine` 0.075, `home-rule` 0.186, `hygiene-links` 0.218,
`silence-is-a-claim` 0.143 — all under 0.30. A synthetic padded body scores 0.49 and up. The
negative controls live in `tests/style.rs` as synthetic bodies: tests never read the live store.

## Exceptions (named, not accidents)

- **Code spans** (`` `...` ``) are stripped before counting. A long SQL line is evidence.
- **Blockquoted lines** (`>` at line start) are dropped: quoted speech is not the author's glue.
- **`[[links]]`** are stripped as prose and counted as evidence tokens.
- **Identity rows** are prose by design and are never nominated: `self:*` (stored as `self-<pen>`,
  because keys are slugified), `self-<pen>`, and `agent-bootstrap`. The prefix is wider than one
  pen — it also exempts a row a writer keys `self-audit-notes` — so the report states the count in
  `skipped_identity`; the exemption is visible, not inferred.

## Deliberately not rules

- **Words per line.** `hygiene-links` is 45 words per line and is one of the cleanest doctrine rows;
  line length measures how an argument is laid out, not whether glue was dropped.
- **Body length.** Long is not padded. A run record's length is not a style event.
- **`★` count, `**` as a verdict.** Bold warns; it never refuses. The store's own 2026-10-14 audit
  found its bold ruler over-counted.
- **Headers as a refusal.** A header nominates for an edit, like everything else here.

## Advisory, never a refusal

`memory_upsert` and `memory_append` return `style: {spec, score, reasons, metrics}` when a rule
fires, and omit the key when none does. **The write succeeds either way.** The store's refusals are
for category errors — a run record is not a memory, a banner replaces a row. Style is not a
category error: refusing at 03:00 for a cosmetic cause costs a write, and `force: true` would
become the cheapest path around the gate, the failure #229 already measured.

The finder `memory_style` runs the same function over visible rows, ranked by score, with `total`
the true count before `limit`. It is the same ruler as the hint, so the write path and the sweep can
never disagree. Like `memory_garbage`, a row there is a **nomination for an edit**, never a delete:
style is authored, not administered. It uses no encoder and writes nothing.

`memory_fold` is the third writer of prose and does **not** carry the hint in this change. Fold
grows a keeper a line at a time and is the path that most reliably turns a clean row into glue, so
it is the next caller to adopt this ruler — deliberately named here so it does not read as
overlooked.

## Where the number lives

`src/store/style.rs`: `GLUE_THRESHOLD`, `MIN_TOKENS`, `FILLER_THRESHOLD`, `SPEC`. Change the ruler
here and in this document in the same commit. A score never arrives without an author.
