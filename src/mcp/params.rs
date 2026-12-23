use super::*;
use crate::wire::search::Field;

pub(super) const REEMBED_DESCRIPTION: &str = "\
Queue every stored document that needs (re-)embedding, and rebuild the derived index. Needed when \
the encoder changes — a different model, projection or dimension — because the vector table's width \
is fixed when it is created, and the store refuses to reinterpret stored vectors rather than hand \
back wrong neighbours. It also re-parses every body to rebuild the `[[link]]` graph, whose edges are \
computed at write time and so do not follow a parser change on their own. It repairs a torn index \
too: a document with no vector is queued, and the index is what says so — nothing on the row claims \
it was indexed. The rows \
(`memory` — keys, tags, titles, bodies; `project` — a project's own fields) are the source of truth; \
everything this touches is derived, so nothing written can be lost and re-running it is harmless. \
It is a PRODUCER, not an embedder: it returns immediately with `{queued: N}` and a background worker \
embeds the documents one at a time, so a rebuild is no longer an hour-long write outage. Only a \
dimension change still blocks, and only for the table's drop and recreate.";

pub(super) const UPSERT_DESCRIPTION: &str = "\
Upsert one memory. A MEMORY IS A COHESIVE SET OF FACTS ABOUT ONE TIGHTLY SCOPED SUBJECT — a \
small, complete picture of one narrow thing: a decision and its reason, a rule, a correction, a \
hard-won lesson. It is NOT an occurrence: if you are recording that something happened, ran, or \
was checked once, write it to the record shelf instead (`record append source=… kind=… summary=…`). \
The scope test: state the scope in one phrase (\"why the word recess\"). If it can only be named as \
a topic (`recess`, `hygiene-hygiene`), it is a page — split it by the questions it answers. One \
tight scope per memory — closely clustered facts, one per line; never a misc/gotchas bucket. A \
second subject is a second memory linked with `[[…]]`; do not append over time to the same row, \
because that is how a scope grows with the calendar. Name the key for the CLAIM it states, not the broad subject (`a-memory-is-a-nugget-not-a-ledger`, \
not `recess`) — the subject is the graph. Keys are UNDATED addresses — put dates in \
`body` or `source`; a date in a NEW key is refused. WRITE in smart-caveman. Before saving, check: \
self-contained · cohesive · hard-won · linked. Trim junk on edit; never add a second subject. Merge \
redundant memories of the same scope by hand: weaker is folded into stronger and `memory_delete` \
the loser. Skip facts cheap to derive, live state, or one-off. PATCHING: every field is optional — \
omit one and the stored value is left alone, so a single field can change without resending the row. \
Empty is an instruction: `source: \"\"` clears it and `tags: []` clears them, but `title`/`body` may \
never be empty. A new key needs both a `title` and a `body`. The reply's \
`queued` says whether this write scheduled an embed: a written document is indexed a moment later by \
the store's encode worker, so a semantic search straight after a write may not see it yet. Nothing on \
the ROW records encoding state — the queue holds the work and the index holds the result, by design. \
The same reply carries `body_chars` (stored body length) and `links` (only the `[[...]]` edges this \
write created, project targets as `prj:key`; empty when none). On a CREATE the reply also carries \
`near`: up to three visible existing rows whose stored vectors sit within cosine distance 0.10 of \
the new document, each as `{key, distance, title}` (empty when nothing is near). It is an advisory \
receipt naming what matched, never a refusal and never a change to the write; updates omit it. \
PROVENANCE: pass `from_record: <record id>` when promoting a record-shelf row to a memory; the id \
must name an existing record at write time, is stored in the `from_record` column, echoed in the \
reply, and survives later pruning of the record. On merge/fold the keeper keeps its OWN \
`from_record` (two stamps are never merged).";

pub(super) const UPVOTE_DESCRIPTION: &str = "Upvote the memories that shaped this task — one that changed a \
decision, dodged a bug, or you followed its law. A bare fetch is a visit, not this. Pass every key \
that earned its keep in one call; under-voting starves the store's own rankings.";

pub(crate) const GET_NUDGE: &str = "Shaped your task? memory_upvote this key.";

pub(super) const HISTORY_DESCRIPTION: &str = "\
List a memory's versions: the states its DOCUMENT (`title` + `body`) held before each change, oldest \
first — so `n = 1` is the first state that was replaced, and the state you see in the live row is the \
one that is NOT here. Bodies are not returned: pick an `n` from this list, then read it with \
`memory_get version=N`. Omit `key` for the INDEX of every key holding versions, where `orphan` marks \
keys whose memory is GONE — that history is then the only copy of its content, which is why a delete \
leaves something findable. A version is reached by ADDRESS and is never embedded: `memory_history KEY` \
answers for a deleted key exactly as it does for a live one. Older versions are retired by the \
store's keep-N retention policy (`history_keep`, default 3); this lists the retained window, and \
`memory_diff` reads that same window.";

pub(crate) const HISTORY_LIMIT: usize = 100;

pub(super) const DUPES_DESCRIPTION: &str = "\
Find duplicate *candidates*: memory pairs whose documents sit closer than a tight `max_distance` \
(default 0.05). Nearest first, titles shown. Candidates, not verdicts — `memory_get` both before \
merging. **Every pair carries a `class`, and distance cannot decide it**: `duplicate` (near-identical \
bodies — a keeper/loser plan is safe), `series` (both keys are dated steps of one series: NEVER merge \
— each row is the only record of its day), `artifact` (both bodies are verbatim captures with a \
recoverable source — collapse into ONE row that cites it), `paraphrase` (same mechanism restated: \
shared identifiers with ~0 line overlap, or title token Jaccard >= 0.5 — read both and fold by hand, \
never merge), `contradiction` (same identifier with incompatible claims on a named field such as \
status or event — NEVER merge: the later row supersedes, verify the newer measurement by re-running \
it, then delete the older row), `distinct` (close by embedding, different by content: report and \
move on). Each pair \
carries `shared_identifiers`, `title_jaccard` and `same_mechanism` as separate signals, never a \
blended score. `plan: true` returns the merge plan instead: keeper/absorbed steps for `duplicate` \
only, and a refusal with its reason for every other pair and for any merge the caller cannot write \
(both rows must be writable, because a merge writes the keeper and deletes the absorbed row). ★ The reply carries `see_also`, naming the \
store's adjudication note: read that key BEFORE opening two bodies. `class` is a hint, not a verdict, \
and `distinct` is where real duplicates hide. ★ Detection is global, reporting is per reader: a pair \
is invisible unless you can see BOTH rows, because a duplicate involving a private row belongs to \
that pen alone — never to another reader, not even redacted. The reply states `scope_info` (`over the \
N rows you can see`); an empty list means no visible pair, never that the store is clean.";

pub(crate) const DUPES_LIMIT: usize = 50;

pub(super) const SEARCH_DESCRIPTION: &str = "\
Hunt memory by meaning (`query`) or by literal (`pattern`) — semantics reach sense; `pattern` reaches \
a half-remembered string (a key, a filename, an error). `mode` reads `pattern` as `literal` (a \
substring, the default) or `regex`. Both legs and the filters intersect (all must hold); omit all to \
filter the whole store. `created_after`/`created_before` and `updated_after`/`updated_before` are ISO \
windows over the timestamps (`updated_after` is the \"what changed since I last woke\" filter). Hits \
carry `key` and `via` (which leg — `semantic`/`lexical`/`both`/`listing` — found the row) by \
default; `fields` adds more, body never. When a `query` matches unfiled short-term items, a \
`short_term` section returns them each marked `provisional: true` (up to `k`, capped at 10): an \
unfiled item is not a claim and may be merged or discarded; when there are none the section is \
absent. `memory_get` \
the hit(s) you'll use; a known `key` goes straight there. Nothing fits? Widen — raise `k`, loosen \
`max_distance`.";

pub(super) const MERGE_DESCRIPTION: &str = "\
Integrate one redundant memory about the SAME tightly scoped subject into another and delete it — \
never concatenate distinct subjects into a page; split a page instead. Every line of `from`'s body that `into` does not \
already carry is appended to `into` VERBATIM — nothing is lost, nothing is paraphrased — then every \
`[[from]]` reference is repointed at `into` (bodies, the `[[…]]` graph, and any project `preload` \
naming it) and `from` is deleted. `into` SURVIVES: name the keeper as `into`, because you are judging \
which of the two is the stronger memory. Lines `into` already carries are not appended, so a merge \
REMOVES redundancy — that is what it is for, and a merge that only ever appends is the thing this \
replaces. The survivor takes the EARLIER `keep_until` of the two — absorbing an expiring body into a \
permanent one would launder the promise its author made. Fold the prose yourself first (an ordinary \
upsert) when you want the survivor to read as one thing rather than as an append: nothing is then missing, `integrated` comes back empty, and the \
call has nothing to integrate. Returns `integrated` — the lines it appended on your behalf — so the fold it \
made for you is visible. Both keys must exist: a merge into a typo would destroy the source. To \
discard prose on purpose use `memory_delete`: a merge integrates, a delete discards. `[[prj:from]]` \
is not rewritten (that names a project). Reports what moved.";

pub(super) const FOLD_DESCRIPTION: &str = "\
Fold one redundant memory's lines about the SAME tightly scoped subject into another WITHOUT deleting the source and WITHOUT needing write \
authority on the keeper. This is the cross-pen maintenance verb: `memory_merge` is a PATCH, so it \
needs the survivor's write authority, and two sibling pens can never tidy each other's rows with \
it. A fold can only APPEND — it cannot change the keeper's title, audience, tags, or any line it \
already carries — so it takes only the READ gate on both rows, plus the keeper's lease if it is \
PROTECTED. The keeper takes the EARLIER `keep_until` of the two — a fold must not launder an expiring \
body into a longer life. It records `edited_by` (the pen that folded) and the absorbed key, and it \
names both in its report. It never deletes `from`, never repoints `[[links]]`, and never touches a project \
preload: removing the absorbed row is the act of the pen that answers for it, and this verb \
deliberately cannot do it. It requires a PROVEN pen: an append nobody is named for is \
indistinguishable from a mistake, so an unproven caller is refused rather than recorded with no \
actor. It is not for growing a keeper into a page: if the two rows answer different questions, \
keep them separate and link them. If the keeper already carries every line, it says so and writes nothing \
rather than paraphrasing. Use `memory_merge` when you DO hold the survivor and want the source gone.";

pub(super) const ADOPT_DESCRIPTION: &str = "\
Take responsibility for a memory: `owner` becomes the calling pen. This is NOT authorship — \
`asserted_by` is frozen and unaffected, and `owner` is who is ANSWERABLE, not who typed it. You may \
adopt an OWNERLESS row you can read; a row that already has an owner can be taken only by an \
ancestor of that owner, and only with `force: true`, because a pen's work is not up for grabs by a \
sibling or a stranger who happens to notice it. A row you cannot read cannot be adopted: taking a \
private row by noticing it exists is not a right. A finger adopts as its parent. Recorded in the \
pen ledger (`adopt`, with the previous owner). An ownerless row is a legitimate state — adopting is \
a choice, never a duty. PASS `to` TO GIVE THE ROW TO ANOTHER PEN: a pen may name itself or its own \
subtree, and naming anyone else needs a LIVE BORROW of `estate` (root reach is lent, never assumed). \
Taking an already-owned row needs `force: true`.";

pub(super) const PROJECT_UPSERT_DESCRIPTION: &str = "\
Create or patch a project — an activity completed over time: identity, status, prose, and an \
ordered `preload`. A project is the structure half of the store and a container you can stand \
inside; facts go in memories, where the store matches them by meaning. `key` is a plain slug — the \
name is the identity, `prj:`/`prj-` are accepted and stripped, and a memory may share it. \
`status` is todo|active|paused|done|aborted — `done` and `aborted` both end a project, and there is no delete; \
`owner` is a set of names, e.g. [\"Cline\",\"James\"] — free text, since the store keeps no list of \
who exists (and `me` would mean whatever reader asks). `preload` is the ORDERED list of memory keys to load as \
context to work \
in here; it replaces the previous list, and it may name memories this project did not author \
(conventions, boot notes). `start_date`/`end_date` are ISO dates (`YYYY-MM-DD`): `start_date` is \
yours if you state one, else it is stamped the moment the project stops being `todo` — a `todo` \
project has NOT started — and it is never cleared, so a start on a `todo` project means it was \
worked on once and parked. `end_date` is stamped when `status` becomes done|aborted — `status` says \
HOW it ended, the date only says WHEN, and reopening clears it. PATCHING: every field is optional — \
omit one and the stored value is left alone, so `project_get` is NOT required to edit a single \
field. Empty is an instruction: `goal: \"\"`/`state: \"\"` clear, `owner: []` unassigns, and \
`tags: []`/`preload: []` clear — but `title`/`status` may never be empty (an empty `status` is \
refused, not quietly read as `todo`). A new key needs a `title`. A memory joins a project by \
carrying the `prj:<key>` TAG; nothing links it. List a project's memories with `memory_search`'s \
`tags` filter.";

pub(super) const PROJECT_GET_DESCRIPTION: &str = "\
Read one project whole, with its `preload` resolved — the ordered context to load (project -> \
memory), titles hydrated. A referenced key whose title is null resolves to nothing: a forward \
reference or rot. The read reports it rather than hiding it. `hydrate` (`none` default, `snippet`, \
`full`) optionally carries each preload memory's BODY, so a project can be a warm start rather than \
a reading list; the bodies ride in a sister `bodies` table, in preload order. Membership is a TAG, \
not a relation: a project's memories are the ones carrying `prj:<key>`, found with `memory_search`'s \
`tags` filter (intersect with a topic tag to narrow to one facet).";

pub(super) const PROJECT_LIST_DESCRIPTION: &str = "\
List projects — the cheap index over them (`key`, `status`, `owner`, `tags`, `title`, `goal`, \
`start_date`, `end_date`; never `state`, which is a `project_get` away). Filters intersect: `status`, `tags` (every listed \
tag must be present) and a literal/regex `pattern` over `key`/`title`/`goal`/`state`. Omit them \
all to list every project.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistorySearchParams {
    #[schemars(
        description = "Words to find in ANY past state of any document — superseded, rewritten or deleted. Exact tokens, not meaning: this is the axis for hashes, keys and negations."
    )]
    pub query: String,
    #[serde(default)]
    #[schemars(description = "Most hits to return (default 10).")]
    pub k: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryEraseParams {
    #[serde(default)]
    #[schemars(
        description = "One key's history to erase. It must have NO live memory row — delete the row first, which snapshots it, then erase the history."
    )]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Erase the history of EVERY key whose memory row is gone — the pile a delete leaves behind. One transaction; reports how many keys and versions went."
    )]
    pub orphans: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Retention policy: keep the newest N versions per key and erase the rest. N must be at least 1; live rows are checked for ownership and protected leases, and refused keys are reported."
    )]
    pub keep: Option<usize>,
    #[serde(default)]
    #[schemars(
        description = "REQUIRED and must be true. This is the store's only act that destroys text: versions are not backed up anywhere else, and nothing can restore them afterwards."
    )]
    pub confirm: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpsertParams {
    #[serde(default)]
    #[schemars(
        description = "Stable slug naming the CLAIM (what the row says), not the broad subject — a subject is a set of linked memories. Reuse patches that memory; a new key is created."
    )]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(description = "One sharp line. Omit to keep the stored one; never empty.")]
    pub title: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Facts, one per line. Link memory with `[[other-key]]`. Omit to keep the stored body; never empty."
    )]
    pub body: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Proof stone: command/path/repo that derive this. Never live state. Omit to keep it; an empty string clears it."
    )]
    pub source: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Where this came from, when it is NOT you: a URL, a file, a command, `my inference`. Recorded BESIDE the store-stamped `asserted_by` (who spoke), so relaying a fact never makes you its source. Omit when you are the origin."
    )]
    pub origin: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Aspects of the subject, e.g. storage, gotchas. Omit to keep the stored tags; `[]` clears them."
    )]
    pub tags: Option<Vec<String>>,
    #[serde(default, rename = "as")]
    #[schemars(
        description = "Credit this write to one of your OWN DESCENDANTS — a finger doing the work — instead of yourself. The store checks that it is below you AND that you hold a LIVE lend for it (`pen_lend`): parentage alone is not enough, because a lend expires and can be revoked, and an inheritance cannot. `asserted_by` names the descendant; `owner` stays with the pen that answers for it (a finger's work is its parent's). Omit to write as yourself."
    )]
    pub as_pen: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Make this row PRIVATE to the writing pen (`true`), or public (`false`). Omit to keep the stored audience. Private is the READ tier: the row is invisible to every other pen — not as a hit, a title, a count or a backlink — and readable by you alone, plus the owner's recorded forensic path. The audience is derived from the PROVEN identity, so this flag cannot name someone else. Unencrypted: the file, the snapshot and the off-cluster copy hold it in plaintext, so it protects against another agent using the tools and against nothing else."
    )]
    pub private: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "An explicit AUDIENCE: `public`, or up to 8 comma-separated addresses — `pen:<name>` (exactly that pen) or `subtree:<name>` (that pen and everything below it). This NAMES others, so it is a SHARE and it is validated against the registry; `private: true` is the derived form that can only name the writer. Examples: `pen:james,pen:cline` = me and Cline and nobody else; `subtree:james` = James and his whole branch. Note that a pen above you does NOT see a `pen:` row by ancestry — ask for the ancestor explicitly if you want it. Omit to keep the stored audience."
    )]
    pub audience: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "`keep_until` is a promise the store keeps: after that instant the row is gone from the live store — no read returns it, no version survives it, no tombstone remembers its key, and the queue cannot re-embed it. It is not gone from the world: the consistent snapshot holds it for up to 6 hours and the daily off-cluster backup for up to 7 days (168h TTL), and this store promises nothing beyond that window. A UTC timestamp `YYYY-MM-DD HH:MM:SS`; a bare date is refused. Set it at write time; extend by upserting again with a later stamp, or clear it with an empty string."
    )]
    pub keep_until: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Soft doubt deadline: an ISO date (`YYYY-MM-DD`) or UTC timestamp (`YYYY-MM-DD HH:MM:SS`). Past it the row still reads, marked `recheck_due`, and appears in the due queue. Advisory only — never hides or deletes. Omit to keep the stored date; an empty string clears it."
    )]
    pub recheck_by: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "The record shelf row (`record.id`) this memory is being PROMOTED from. Must name an existing record at write time or the write is refused. Stored as `from_record`, echoed in the reply, and kept by this row after the record is later pruned. On merge/fold the keeper keeps its own stamp; two stamps are never merged."
    )]
    pub from_record: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Why THIS change — recorded beside the version this write creates, so a later reader (`memory_history`) learns the intent instead of reconstructing it. Only a change to `title`/`body` creates a version; a note alone does not."
    )]
    pub version_note: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Bypass the write gates: the run-shape gate (`memory_upsert` REFUSES a body that looks like a play-by-play — three timestamps, or one plus two run markers — and names `record_append` instead, because a memory is a claim and an occurrence belongs on the shelf) and the dated-key gate (a NEW key carrying an ISO date is refused, naming an undated key or `record_append`). Pass `force: true` when you read that refusal and still mean it."
    )]
    pub force: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Write only if the memory is STILL at this `version` (the field `memory_get` returns). A mismatch writes nothing and returns `status: conflict` with the current version — the safe way to read-modify-write (a bank balance, a counter). `0` means 'this key does not exist yet'. Omit for last-write-wins."
    )]
    pub expected_version: Option<i64>,
}

impl UpsertParams {
    pub(super) fn into_patch(self) -> std::result::Result<store::Patch, String> {
        let audience = self
            .audience
            .map(|a| crate::names::Audience::new(&a).map_err(|e| e.to_string()))
            .transpose()?;
        Ok(store::Patch {
            acted_by: None,
            key: self.key.map(|k| crate::names::Key::slug(&k)),
            title: self.title,
            body: self.body,
            source: self.source,
            asserted_by: None,
            origin: self.origin,
            tags: self.tags,
            private: self.private,
            audience,
            keep_until: self.keep_until,
            from_record: self.from_record,
            recheck_by: self.recheck_by,
            version_note: self.version_note,
            expected_version: self.expected_version,
            force: self.force.unwrap_or(false),
        })
    }
}

pub(super) const SEMANTIC_SEARCH_DESCRIPTION: &str = "\
Search the whole store by meaning: every document type that has vectors, one `type` if you name it, \
or the GRAVEYARD of deleted documents when `deleted` is true. Live and deleted results are never \
merged — a tombstone hit gives `type`/`key`/`distance`/`deleted_at` and no body, because a deleted \
document is a name to look up rather than text to read (`memory_history KEY` holds what it said). \
`memory_search` remains the memory-only alias.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticSearchParams {
    #[serde(default)]
    #[schemars(description = "Phrase to hunt with, matched against each document's embedding.")]
    pub query: Option<String>,
    #[serde(rename = "type", alias = "kind", default)]
    #[schemars(
        description = "Restrict to one document type (`memory`, `project`). Absent = every type that has vectors."
    )]
    pub doc_type: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Search the GRAVEYARD: documents that were deleted. Never merged with live hits — it is a different index. Returns keys and `deleted_at`, never bodies."
    )]
    pub deleted: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Most hits to bring back (default = configured k).")]
    pub k: Option<usize>,
    #[serde(default)]
    #[schemars(description = "Cosine-distance ceiling (0-2). Smaller = closer.")]
    pub max_distance: Option<f32>,
    #[serde(default)]
    #[schemars(
        description = "Extra hit fields for live hits (tombstones always return `type`, `key`, `distance`, `deleted_at`)."
    )]
    pub fields: Vec<Field>,
}

pub(super) const REMINISCE_DESCRIPTION: &str = "\
Return unfiled short-term items FIRST, each marked `provisional: true`: an unfiled item is not a \
claim, it may be merged or discarded by the consolidator. Short-term matches come from the lexical \
(FTS5) and, once encoded, semantic legs. Then closely matching long-term memories from the \
existing search path. Each section reports its own `error`, so a failed lookup is never an empty \
list. Read-only: counts no visits and writes no audit.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReminisceParams {
    #[schemars(
        description = "Words to search for. Matched over the short-term queue by FTS5 and, for encoded rows, semantic similarity, then by the memory search."
    )]
    pub query: String,
    #[serde(default)]
    #[schemars(description = "Most short-term items to return (default 10).")]
    pub limit: Option<usize>,
    #[serde(default)]
    #[schemars(description = "Most long-term memory hits (default = configured k).")]
    pub k: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchParams {
    #[serde(default)]
    #[schemars(description = "Phrase to hunt with. Matched against embedded document.")]
    pub query: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Literal/regex pattern over `key`/`title`/`body` — for a half-remembered literal (a key, a filename, an error string). Intersects with `query` and the filters. Blank = no lexical leg."
    )]
    pub pattern: Option<String>,
    #[serde(default)]
    #[schemars(description = "How `pattern` is read: `literal` (substring, default) or `regex`.")]
    pub mode: Option<MatchModeParam>,
    #[serde(default)]
    #[schemars(description = "Most hits bring back (default = configured k).")]
    pub k: Option<usize>,
    #[serde(default)]
    #[schemars(
        description = "Cosine-distance ceiling (0-2). Smaller = closer. Applies to the SEMANTIC leg only — if it cuts everything the list is filled from the word index and `search.semantic_candidates` reads 0."
    )]
    pub max_distance: Option<f32>,
    #[serde(default)]
    #[schemars(
        description = "Keep only rows the semantic leg ranked. An empty list then means NO instead of being refilled from the word index. Still subject to `max_distance`, so at the default ceiling it asks 'did my phrase reach anything under the ceiling', not 'anything real' — pass a wide `max_distance` (e.g. 1.2) when testing existence."
    )]
    pub semantic_only: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Link-neighbour hops drag in (0 = off).")]
    pub expand: Option<u8>,
    #[serde(default)]
    #[schemars(description = "Tag filter; a memory must carry EVERY listed tag.")]
    pub tags: Vec<String>,
    #[serde(default)]
    #[schemars(description = "Minimum embedded-document size, in chars.")]
    pub min_chars: Option<usize>,
    #[serde(default)]
    #[schemars(description = "Maximum embedded-document size, in chars.")]
    pub max_chars: Option<usize>,
    #[serde(default)]
    #[schemars(
        description = "Only memories created at or after this ISO timestamp (`YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`). Compared lexicographically, so a date bounds the whole day."
    )]
    pub created_after: Option<String>,
    #[serde(default)]
    #[schemars(description = "Only memories created at or before this ISO timestamp.")]
    pub created_before: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Only memories last written at or after this ISO timestamp — the \"what changed since I last woke\" filter."
    )]
    pub updated_after: Option<String>,
    #[serde(default)]
    #[schemars(description = "Only memories last written at or before this ISO timestamp.")]
    pub updated_before: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "EXACT address: return only the row whose key is this. Never a body scan — use `pattern` for \"this word appears somewhere\"."
    )]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Read `key` as a PREFIX (`alerts-2026-11-`). Explicit on purpose: a prefix that silently widened an exact request is the failure this predicate removes."
    )]
    pub key_prefix: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "`true` returns only rows with NO `memory_link` edge in either direction — never linked, never named. Answered from the edge table, so it costs one join, not a body scan; intersects every other filter, and a row that gains an edge stops appearing with no reparse."
    )]
    pub orphans: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "`true` returns only rows whose tag array is empty — the population `memory_stats.untagged` counts. Answered from the tag column; intersects every other filter."
    )]
    pub untagged: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "`true` returns only rows with zero upvotes (`times_useful = 0`). Answered from the row; intersects every other filter."
    )]
    pub never_voted: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "`true` returns only rows with no `memory_version` snapshots — written once and never rewritten. Answered from the version table."
    )]
    pub never_edited: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Minimum upvotes (`times_useful`).")]
    pub min_votes: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Maximum upvotes (`times_useful`). 0 is the never-voted set.")]
    pub max_votes: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Minimum distinct memories linking TO a row. Answered from `memory_link`, never by parsing bodies."
    )]
    pub min_in_links: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Maximum distinct inbound linkers. 0 is nothing cites it.")]
    pub max_in_links: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Minimum distinct outbound link targets.")]
    pub min_out_links: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Maximum distinct outbound link targets. 0 is it cites nothing.")]
    pub max_out_links: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "`true` returns only rows named in some project's `preload` — the rows a session starts with."
    )]
    pub in_preload: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Only rows at least this many days old (derived from `created`; ISO windows remain `created_after`/`created_before`)."
    )]
    pub min_age_days: Option<u32>,
    #[serde(default)]
    #[schemars(description = "Case-insensitive substring, scoped to the TITLE field only.")]
    pub title: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "PROJECTS ONLY (`active`, `paused`, …). A memory search REFUSES it by name rather than ignoring it — a dropped filter is a widened search."
    )]
    pub status: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Extra hit fields to return, alongside the always-present `key` and `via`. Omit for the lean default (`key` + `via`); `via` may be named but is always returned. E.g. `[\"title\",\"tags\",\"distance\"]`."
    )]
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "How a `pattern` is read on `memory_search` (the lexical leg).")]
pub enum MatchModeParam {
    #[schemars(
        description = "A plain substring, case-insensitive; regex metacharacters are literal text."
    )]
    Literal,
    #[schemars(
        description = "A regex, case-insensitive by default (opt out with a leading `(?-i)`)."
    )]
    Regex,
}

impl MatchModeParam {
    pub(crate) fn to_mode(self) -> MatchMode {
        match self {
            MatchModeParam::Literal => MatchMode::Literal,
            MatchModeParam::Regex => MatchMode::Regex,
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyParams {
    #[schemars(description = "Memory key. Slug.")]
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnownedParams {
    #[schemars(description = "Maximum rows to list, newest first. Default 50.")]
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WhoisParams {
    #[schemars(description = "Pen name. Slug. `whoami` reports your own.")]
    pub pen: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreezeParams {
    #[schemars(
        description = "The pen to freeze or unfreeze. The caller or one of its ancestors may."
    )]
    pub pen: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WhoCanParams {
    #[schemars(description = "Memory key to audit.")]
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MintParams {
    #[schemars(
        description = "Name of the pen to create. A name is SPENT once minted: a retired pen keeps its name, so a minting parent must generate a unique one (a hash suffix is the obvious way: `finger-9f3a1c`)."
    )]
    pub name: String,
    #[schemars(
        description = "`finger` for a mechanism a hand uses for one job, `self` for something that stands as itself. Never inferred from the name: a slash proves nothing."
    )]
    pub kind: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RotateParams {
    #[schemars(
        description = "The pen whose secret to replace. Omitted = YOURS. A pen may rotate itself or a DESCENDANT, never a peer and never an ancestor."
    )]
    pub pen: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LendParams {
    #[schemars(
        description = "The DESCENDANT to lend to — a finger you minted. It must be below you."
    )]
    pub pen: String,
    #[schemars(
        description = "How long the lend lasts, in seconds. It expires on its own; `sudo_release` ends it sooner. Maximum 86400."
    )]
    pub secs: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SudoParams {
    #[schemars(
        description = "The pen whose authority you want — usually `estate`, which has no identity of its own and can only ever be used this way."
    )]
    pub powerful: String,
    #[schemars(
        description = "How long the session lasts. It cannot outlive the policy that permits it, expires by itself, and `sudo_release` ends it sooner. No cache: revocation takes effect on the next call."
    )]
    pub secs: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SudoPassParams {
    #[schemars(
        description = "The authority being passed — the `powerful` pen of the session you hold."
    )]
    pub powerful: String,
    #[schemars(
        description = "A DESCENDANT of yours. A session may be passed down, never sideways to a peer and never back up."
    )]
    pub pen: String,
    #[schemars(
        description = "How long the receiver holds it. It cannot outlive the session it came from; asking for more is refused, not clamped."
    )]
    pub secs: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SudoSessionsParams {
    #[schemars(
        description = "Whose live sessions to list. Omit to see ALL pens — the question an operator asks before an audit; name a pen to see just that one. A session is live until it expires, and `expires_at` is the store's own clock."
    )]
    #[serde(default)]
    pub pen: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SudoReleaseParams {
    #[schemars(
        description = "The `powerful` pen of the session to end. Its whole pass-down chain dies with it."
    )]
    pub powerful: String,
    #[schemars(
        description = "Whose session to end: omit for your own, or name a DESCENDANT (a finger you lent to). A pen that lent authority must be able to stop what it lent, or a runaway finger is stoppable only by the finger."
    )]
    #[serde(default)]
    pub pen: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    #[schemars(
        description = "Memory key, or several as an array (`keys` is accepted too). One key returns one memory; several return an array in request order, with per-key errors for misses."
    )]
    #[serde(alias = "keys")]
    pub key: OneOrMany,
    #[schemars(
        description = "Read version `n` instead of the live row — the state that change replaced. `memory_history KEY` lists them. Counts no `visits`: a past state is not the memory."
    )]
    #[serde(default)]
    pub version: Option<i64>,
    #[schemars(
        description = "Return the body without counting a `visit` (default false). A normal read counts; hygiene sets this true so judging a row does not make it look used. A `version` read never counts either way."
    )]
    #[serde(default)]
    pub audit: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryParams {
    #[schemars(
        description = "Memory key. Slug. OMIT for the index of every key holding versions — which is how a key whose memory is GONE is found at all (`orphan`)."
    )]
    #[serde(default)]
    pub key: Option<String>,
    #[schemars(
        description = "Index mode only (`key` omitted): return just the keys whose memory is GONE — history that is now the only copy of its content."
    )]
    #[serde(default)]
    pub orphans_only: bool,
    #[schemars(description = "Most rows to return. The reply states the true total regardless.")]
    #[serde(default)]
    pub limit: Option<u32>,
}

pub(super) const APPEND_DESCRIPTION: &str = "\
Append ONE line to an existing memory when the fact belongs to the SAME tightly scoped subject — a \
detail of the same small picture, never a new event about the topic over time. If the line \
introduces another subject or a dated occurrence, write a NEW memory (linked `[[…]]`) or a \
`record append`, not an append. No key read, no title, no tags, no body resent: one call appends \
the line to the existing memory and returns the version it superseded. It NEVER creates (a missing \
key is refused and names `memory_upsert`, because a subject that does not exist yet needs a title) \
and it never changes the title, audience, tags or an existing line, and it KEEPS the stored \
`keep_until` (use `memory_upsert` to extend or clear a deadline). A line the body already carries \
is a no-op, so a retry is safe. Do not use this to keep one row alive forever: a subject with many \
things to say is a set of linked scoped nuggets, not an append-only page.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppendParams {
    #[schemars(
        description = "The memory to continue. It must exist: an append is a continuation, not a create."
    )]
    pub key: String,
    #[schemars(
        description = "ONE line, the fact to add. No newlines — one call per line. A line the body already carries is a no-op, so retrying is safe."
    )]
    pub line: String,
    #[serde(default)]
    #[schemars(
        description = "Write even if the RESULT would look like a run record. The gate inspects the body after the append, not the line, because three terse appends of an `HH:MMZ ...` line build exactly the body `memory_upsert` refuses. Deliberate override, same as upsert's."
    )]
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MergeParams {
    #[schemars(
        description = "The key to delete — the weaker memory. Its lines are integrated into `into`, its `[[…]]` references are repointed at `into`, then it is deleted."
    )]
    pub from: String,
    #[schemars(
        description = "The key that survives — the stronger memory. You are judging which is which by naming it here. Any line of `from` this does not already carry is appended to it verbatim, so its information is in it when the call returns."
    )]
    pub into: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameParams {
    #[schemars(
        description = "The existing memory key to rename. Must exist and be one the proven pen could delete."
    )]
    pub key: String,
    #[schemars(
        description = "The new key (slug). The rename refuses a key that already exists, and never merges. Links, project preloads and triage pair addresses follow the row in one transaction; versions stay addressed under the old key."
    )]
    pub new_key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FoldParams {
    #[schemars(
        description = "The key whose lines are appended to `into`. It is NOT deleted, keeps its owner, and can only be removed by the pen that answers for it."
    )]
    pub from: String,
    #[schemars(
        description = "The key that gains the lines. Its title, audience and tags are untouched; only its body grows, by the lines of `from` it does not already carry."
    )]
    pub into: String,
}

pub(super) const SPLIT_DESCRIPTION: &str = "\
Split one memory into scoped parts in ONE transaction while the source key becomes the HUB. Each \
part needs its own new `key`, `title` and `body`; `tags` is optional and defaults to the source's \
tags. The source row is rewritten as a short index linking every part (its previous body is kept as \
a version with note `split into <keys>`), and each part is written through the existing store path \
with the source audience and keep_until, version note `split from <source>`, a link back to the hub \
and links to its siblings. Incoming links to the source stay valid because the source key survives \
as the hub; outbound links are rebuilt from the written bodies and every changed/created row is \
queued for encode. Refused by the same write-authority and protected-lease rules on the source and \
every destination; a destination key that already exists is refused (split never overwrites another \
row). Records a consolidator decision row (action=split, before/after sizes, outcome=ok).";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitPartParams {
    #[schemars(description = "New memory key for this part. Slug.")]
    pub key: String,
    #[schemars(description = "One sharp title for this part.")]
    pub title: String,
    #[schemars(description = "This part's facts, one per line.")]
    pub body: String,
    #[serde(default)]
    #[schemars(description = "Optional tags for this part; omit to inherit the source's tags.")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitParams {
    #[serde(alias = "source")]
    #[schemars(
        description = "The source memory key to split. It survives as the hub linking the parts."
    )]
    pub key: String,
    #[schemars(
        description = "The scoped parts to create. At least one; keys must be new and distinct, and none may equal `key`."
    )]
    pub parts: Vec<SplitPartParams>,
}

pub(super) const REBALANCE_DESCRIPTION: &str = "\
Move ONE fact/line from one memory to a better-scoped neighbour key in ONE transaction. `fact` must \
exist in `from` as an exact whitespace-normalised line, or an exact substring of one line, and is \
removed from `from` and appended to `to` (not duplicated if `to` already carries it verbatim). \
Requires write authority and the protected lease on BOTH keys; a fact absent from `from` is refused, \
and so is a move that would leave `from` empty (name `memory_merge` or `memory_delete` instead). \
Both sides are snapshotted with version notes `rebalance to <to>` and `rebalance from <from>`; link \
edges and the encode queue are updated through the existing write path in the same transaction. \
Records a consolidator decision row (action=rebalance, before/after sizes, outcome=ok).";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RebalanceParams {
    #[serde(alias = "key")]
    #[schemars(description = "The source memory key that currently carries the fact.")]
    pub from: String,
    #[schemars(description = "The destination memory key that should carry the fact.")]
    pub to: String,
    #[schemars(
        description = "The fact to move: an exact line (whitespace-normalised) or an exact substring of one line in `from`."
    )]
    pub fact: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptParams {
    #[schemars(description = "Memory key. Slug. You must be able to read the row.")]
    pub key: String,
    #[schemars(
        description = "Set true only when the row ALREADY has an owner and you are an ancestor of it. An ownerless row never needs this."
    )]
    pub force: Option<bool>,
    #[schemars(
        description = "Optional owner: give the row to this pen instead of taking it yourself. A pen may name itself or its own subtree; naming anyone else needs a live borrow of `estate`. Omit to adopt as yourself."
    )]
    pub to: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeysParams {
    #[schemars(
        description = "Memory keys: ONE key as a string, or several as an array. Both are accepted, because a single upvote is the common case and making the caller wrap it in a one-element array is ceremony."
    )]
    pub keys: OneOrMany,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(
    description = "One key or many, from either door.\n\n★ A ONE-ELEMENT ARRAY IS NOT A BATCH. Most upvotes are for a single memory, and a client that has\none key should not have to remember a shape. `#[serde(untagged)]` keeps both spellings valid and\nthe store still receives a list, so exactly one code path runs."
)]
pub enum OneOrMany {
    #[schemars(description = "A single key.")]
    One(String),
    #[schemars(description = "Several keys.")]
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn into_vec(self) -> Vec<String> {
        let raw = match self {
            OneOrMany::One(k) => vec![k],
            OneOrMany::Many(keys) => keys,
        };
        raw.into_iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatsParams {
    #[serde(default)]
    #[schemars(
        description = "Also return `all_tags` — the FULL tag vocabulary with counts (count-desc, then name). Off by default so the digest stays lean; on, it is how you see the whole tag set (and its sprawl) instead of inventing a synonym."
    )]
    pub tags: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigGetParams {
    #[schemars(description = "The config item's name, e.g. `recess_daily_time`. Case is folded.")]
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigUnsetParams {
    #[schemars(
        description = "The config item's name to REMOVE. The caller must be one the item's \
                       `set_audience` addresses (you cannot unset what you could not set). If the \
                       item is already absent the call is a no-op that reports `absent`. Case is \
                       folded."
    )]
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigSetParams {
    #[schemars(
        description = "The config item's name. It must ALREADY exist: `config_set` cannot \
                             invent an item, because a value with no written ACL is whoever writes \
                             it first."
    )]
    pub key: String,
    #[schemars(
        description = "The new value, as text. Non-empty; the consumer parses its own units \
                             (`2h`, `true`, a name)."
    )]
    pub value: String,
    #[serde(default)]
    #[schemars(
        description = "Optional: why this value changed. Recorded on the row beside the \
                             previous `source`; omitted keeps the existing reason."
    )]
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigDefineParams {
    #[schemars(description = "The config item's name, created if absent.")]
    pub key: String,
    #[schemars(description = "The value to store, as text. Non-empty.")]
    pub value: String,
    #[schemars(
        description = "Who may WRITE the value: an audience — `pen:<name>`, `subtree:<name>`, or a \
                       comma-separated list, up to 8. NOT `public`: a value anyone can write is not \
                       configuration. You may only name addresses you can reach (yourself, a pen \
                       below you, or anything under the root). On an existing item, rewriting this \
                       audience is limited to its grantor, an ancestor of that grantor, or root."
    )]
    pub set_audience: String,
    #[schemars(
        description = "Who may READ the item: `public` or the same `pen:` / `subtree:` grammar. You \
                       may only name addresses you can reach."
    )]
    pub read_audience: String,
    #[schemars(
        description = "REQUIRED: why this item exists / where the value came from. Configuration is \
                       the trust root, and the reason belongs on the row."
    )]
    pub source: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigListParams {
    #[serde(default)]
    #[schemars(
        description = "Optional prefix to filter names by, e.g. `recess` or `recess_`. Omit for every \
                       item you may read."
    )]
    pub prefix: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimAcquireParams {
    #[schemars(
        description = "The name to lease — free text, a handle two writers share (a `hands-bank` key, a handoff topic). Trimmed; must not be empty."
    )]
    pub name: String,
    #[schemars(
        description = "Who is taking it — your own identifier. The SAME owner re-acquiring RENEWS rather than conflicts; a DIFFERENT owner is refused while the lease is live."
    )]
    pub owner: String,
    #[serde(default)]
    #[schemars(
        description = "Lease length in seconds (default 900, max 86400). The lease EXPIRES on its own, so a crashed holder frees the name without help."
    )]
    pub ttl_seconds: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimReleaseParams {
    #[schemars(description = "The name the lease is over.")]
    pub name: String,
    #[schemars(
        description = "Advisory. Authority is the PROVEN pen, compared with the row's owner: the holder may always release, and an ANCESTOR of the holder may release with a `reason`. The value here is history and cannot grant reach you do not have."
    )]
    pub owner: Option<String>,
    #[schemars(
        description = "Why an ancestor is ending a descendant's lease. Required when the caller is not the holder; a quiet release is indistinguishable from a leak."
    )]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimListParams {
    #[serde(default)]
    #[schemars(
        description = "Optional: one name to inspect. Omit for every claim, EXPIRED rows included — the audit view, so an unexplained stale claim is visible rather than hidden."
    )]
    pub name: Option<String>,
    #[schemars(
        description = "Also return `revocations`: every recorded release by an ANCESTOR of the holder, newest first, with the reason it gave. A holder's own release writes nothing — this is the log of acts on other pens' leases."
    )]
    pub include_revocations: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailSendParams {
    #[schemars(
        description = "Who is writing: `stet` for the self, or `stet/finger-<id>` for one of its fingers. ASSERTED by the caller, not authenticated by the store."
    )]
    pub sender: String,
    #[schemars(
        description = "The SELF the letter is addressed to (`stet`, `twine`). Never a finger: a finger is how a self ANSWERS mail, not who receives it."
    )]
    pub recipient: String,
    #[serde(default)]
    #[schemars(description = "One line, so an inbox can be scanned without fetching bodies.")]
    pub subject: Option<String>,
    #[schemars(
        description = "The letter. Free text — no verbs, no priority, no task fields. If you want something done, ASK, and let the reader decide."
    )]
    pub body: String,
    #[serde(default)]
    #[schemars(
        description = "How the body is encoded: `text` (default), `json`, `gzip+base64`. Declared so the reader does not spend a finger decoding gibberish."
    )]
    pub encoding: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailGrantParams {
    #[schemars(
        description = "Whose name is lent. The caller's OWN name: a pen grants itself, never another pen."
    )]
    pub grantor: String,
    #[schemars(description = "The pen that may send as `grantor`.")]
    pub surrogate: String,
    #[serde(default)]
    #[schemars(
        description = "Comma list of grant scopes; `send` is the only one. Default `send`."
    )]
    pub scopes: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Optional RFC3339 datetime after which the grant lapses, e.g. `2027-01-31T00:00:00Z` (stored and compared in UTC). Omit for standing until revoked."
    )]
    pub expires_at: Option<String>,
    #[serde(default)]
    #[schemars(description = "One line, so a later reader knows why the name was lent.")]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailRevokeParams {
    #[schemars(description = "Whose name was lent.")]
    pub grantor: String,
    #[schemars(description = "Whose grant is being taken back.")]
    pub surrogate: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailSurrogatesParams {
    #[serde(default)]
    #[schemars(description = "The pen whose grants to list. Omit for your own.")]
    pub surrogate: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailIndexParams {
    #[serde(default)]
    #[schemars(
        description = "Page backwards from this `seq` (letters `seq < before`). Omit it to start at the newest letter."
    )]
    pub before: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Most envelopes to return (default 10, max 500).")]
    pub count: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailNextParams {
    #[serde(default)]
    #[schemars(
        description = "Join the queue after this `seq`: only letters `seq > after` are considered. Used ONCE, at join (`mail_index(count: 1)` gives `head`, then `mail_next(after: head)`); after that the read flag is the bookkeeping and `after` can be omitted."
    )]
    pub after: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Block up to this many seconds (max 25) and return the moment an unread letter lands. This is how a hand waits for mail without polling; omit it to check and return immediately."
    )]
    pub wait_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailGetParams {
    #[schemars(description = "The `seq` from `mail_index`, `mail_search` or `mail_next`.")]
    pub seq: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailSearchParams {
    #[schemars(
        description = "Words to look for in the subject, body and sender. Every term must appear; a one-letter term is refused."
    )]
    pub needle: String,
    #[serde(default)]
    #[schemars(
        description = "Page backwards from this `seq` (letters `seq < before`). Omit it to start at the newest match."
    )]
    pub before: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Most envelopes to return (default 10, max 500).")]
    pub count: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailPruneParams {
    #[schemars(
        description = "Delete letters older than this many days. ★ Letters expire because they are kept for a reader, not for the truth. A memory never ends from being UNREAD — only at a deadline its writer declared (`keep_until`), and then it is purged, not snapshotted."
    )]
    pub keep_days: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DupesParams {
    #[serde(default)]
    #[schemars(description = "Cosine-distance ceiling; tight by default. Smaller = stricter.")]
    pub max_distance: Option<f32>,
    #[serde(default)]
    #[schemars(description = "Most pairs to return, nearest first.")]
    pub limit: Option<usize>,
    #[serde(default)]
    #[schemars(
        description = "Emit the MERGE PLAN instead of the pair list: one keeper/absorbed step per `duplicate` pair, with the reason the keeper is the keeper, and every other pair REFUSED with its class and reason. A `series` pair is refused here by construction — a dated sequence is not redundancy, and the refusal is what stops a hand-run merge being ordered against one. A `contradiction` is refused with the disagreeing field and measurements. A duplicate merge is refused when the caller cannot write BOTH rows: a merge writes the keeper and deletes the absorbed row."
    )]
    pub plan: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriageParams {
    #[schemars(
        description = "The two memories this READ verdict is about. Order is normalized: `(a,b)` and `(b,a)` are one pair in the ledger. Both must exist and be visible to the caller."
    )]
    pub keys: Vec<String>,
    #[schemars(
        description = "What the reader concluded: `leave` (read, let it stand) | `merge` | `split` | `delete`. A verdict is NOT approval to act and never executes a fix."
    )]
    pub verdict: String,
    #[serde(default)]
    #[schemars(
        description = "Optional short rationale for the verdict. The verdict is keyed on hashes of both texts, not on this note; who decided is the PROVEN pen from the connection (there is no `by` argument)."
    )]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriageListParams {
    #[serde(default)]
    #[schemars(
        description = "true: only stale verdicts (a recorded title+body hash no longer matches the current text); false: only fresh verdicts; omit: both."
    )]
    pub stale: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Rows to return, newest first. Default 50, max 200.")]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TagsMergeParams {
    #[schemars(
        description = "The tag to replace (normalized; must exist on at least one visible row)."
    )]
    pub from: String,
    #[schemars(
        description = "The tag to merge it into (normalized). Known false friends such as `todo`/`todos` are refused."
    )]
    pub to: String,
    #[serde(default)]
    #[schemars(
        description = "Report what WOULD change without writing (default true). Pass `dry_run: false` to actually apply the tag-only merge."
    )]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectKeyParams {
    #[schemars(description = "Project key — a plain slug (`prj:`/`prj-` accepted and stripped).")]
    pub key: String,
    #[serde(default)]
    #[schemars(
        description = "How much of each `preload` memory's BODY to carry: `none` (default — keys and titles only, a reading list), `snippet` (first ~280 chars), `full` (whole body). Order is preserved; a key that resolves to nothing is shown with a null title, not dropped."
    )]
    pub hydrate: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectUpsertParams {
    #[serde(default)]
    #[schemars(description = "Stable slug — a plain name; reuse replaces that project.")]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(description = "One sharp line. Omit to keep the stored one; never empty.")]
    pub title: Option<String>,
    #[serde(default)]
    #[schemars(description = "What this is for. One line.")]
    pub goal: Option<String>,
    #[serde(default)]
    #[schemars(description = "Mutable current-state prose: where it stands, what's next.")]
    pub state: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "todo | active | paused | done | aborted. Omit to keep the stored status (a fresh project is `todo`); never empty."
    )]
    pub status: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Whose it is: a set of names, e.g. [\"Cline\",\"James\"]. Free text; empty = unassigned."
    )]
    pub owner: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(
        description = "Aspects of the subject, e.g. continuity, storage. Omit to keep them; `[]` clears them."
    )]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(
        description = "ORDERED memory keys to load to work in here; replaces the previous list. May name memories this project did not author."
    )]
    pub preload: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(
        description = "When the work started, ISO `YYYY-MM-DD`. Leave it out and it is stamped the moment the project stops being `todo` (a `todo` project has not started); it is never cleared. State one to backfill a late entry."
    )]
    pub start_date: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "When it ended, ISO `YYYY-MM-DD` — only with status done|aborted (both END a project; `status` says how, this says when). Stamped when omitted, cleared if reopened."
    )]
    pub end_date: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Soft recheck deadline for the project: ISO date (`YYYY-MM-DD`) or UTC timestamp (`YYYY-MM-DD HH:MM:SS`). Past it the project appears in the due queue. Omit to keep it; an empty string clears it."
    )]
    pub recheck_by: Option<String>,
}

impl ProjectUpsertParams {
    pub(super) fn into_patch(self) -> project::Patch {
        project::Patch {
            key: self.key,
            title: self.title,
            goal: self.goal,
            state: self.state,
            status: self.status,
            owner: self.owner,
            tags: self.tags,
            preload: self.preload,
            start_date: self.start_date,
            end_date: self.end_date,
            recheck_by: self.recheck_by,
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectListParams {
    #[serde(default)]
    #[schemars(description = "Only this status.")]
    pub status: Option<String>,
    #[serde(default)]
    #[schemars(description = "Tag filter; a project must carry EVERY listed tag.")]
    pub tags: Vec<String>,
    #[serde(default)]
    #[schemars(
        description = "Owner filter; a project must list EVERY given name (case-insensitive)."
    )]
    pub owner: Vec<String>,
    #[serde(default)]
    #[schemars(
        description = "Literal/regex pattern over `key`/`title`/`goal`/`state`. Blank = no lexical leg."
    )]
    pub pattern: Option<String>,
    #[serde(default)]
    #[schemars(description = "How `pattern` is read: `literal` (substring, default) or `regex`.")]
    pub mode: Option<MatchModeParam>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelSendParams {
    #[schemars(
        description = "The channel key, without the `#`: `general`, `changes`, `emergency`, `ops_team`."
    )]
    pub channel: String,
    #[schemars(
        description = "The message. One log line, not a memory — a fact from a channel becomes a memory only when a pen writes one deliberately."
    )]
    pub body: String,
    #[serde(default)]
    #[schemars(
        description = "Optional `seq` of a message in the SAME channel. A reply to nothing is a new message, and the store says so rather than guessing."
    )]
    pub reply_to: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelHistoryParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
    #[serde(default)]
    #[schemars(
        description = "Return messages with `seq` greater than this. Omit for the beginning."
    )]
    pub since: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Maximum messages to return (default 50, capped at 500).")]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelFetchParams {
    #[serde(default)]
    #[schemars(
        description = "Fetch only this channel's unread messages. Omit to listen to everything at once."
    )]
    pub channel: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Maximum messages to FETCH (default 50, capped at 500). Fetching marks them listened; use `channel_history` to re-read without touching the ledger."
    )]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelMemberParams {
    #[schemars(
        description = "The channel key, without the `#`. Joining `ops_team` also joins `emergency`, in the same transaction: a team that runs the cluster must be reachable when it falls over."
    )]
    pub channel: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelInviteParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
    #[schemars(
        description = "The pen to put in the channel. `estate` or `james` only: an invitation has an inviter. Inviting to `ops_team` also puts the pen in `emergency`."
    )]
    pub pen: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelPresentParams {
    #[serde(default)]
    #[schemars(
        description = "A token for THIS step boundary (e.g. the task key plus a counter). The same token twice inside the short boundary window is the SAME opportunity and adds no miss; a long turn needs `turn_id` to stay one opportunity. Omit only if every call really is a new boundary."
    )]
    pub boundary: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Optional token for the TURN, distinct from the per-step `boundary` (e.g. `brain-48369`). While the same turn_id is presented inside the turn fail-safe window, it is the SAME opportunity and adds no miss even when the step token changes or the turn runs past two minutes. A different turn_id is a new opportunity; absent falls back to the short boundary window. The ledger records both tokens."
    )]
    pub turn_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelWaitParams {
    #[serde(default)]
    #[schemars(
        description = "Return messages the pen was TOLD with `seq` greater than this. Omit (or 0) for everything it has been told."
    )]
    pub after: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Seconds to wait for something to arrive (default 0 = answer now, max 25). ★ This is a WAIT, not a listen: it moves no receipt, so it can never make a pen look up to date."
    )]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelMembersParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelCreateParams {
    #[schemars(
        description = "The channel key, without the `#`: lowercase letters, digits, `_` and `-`. A key is created once; there is no rename."
    )]
    pub channel: String,
    #[schemars(description = "Human title, shown in the listing.")]
    pub title: String,
    #[serde(default)]
    #[schemars(
        description = "`open` (every live self unless it opts out, default) or `list` (invite-only)."
    )]
    pub members: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "What stops working while a member is behind: `none` (default), `writes`, or `all`. ★ A channel with any gate but `none` can only be created by `estate` or `james`, because a channel that can stop a pen writing to the record is a decision that gets a name attached."
    )]
    pub gate: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelGateParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
    #[schemars(
        description = "`none`, `writes` or `all`. ★ `estate` or `james` only: every change is recorded as a `channel_event` row, so a lock always has a name on it."
    )]
    pub gate: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelEventsParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelRetentionParams {
    #[schemars(description = "The channel key, without the `#`.")]
    pub channel: String,
    #[schemars(
        description = "Seconds of message TEXT to keep; `0` = forever (the default). ★ A prune empties `body` and sets `pruned_at`; the message row, its seq and every delivery row survive, so 'you were told seq N' stays answerable. `estate` or `james` only, and the change is recorded."
    )]
    pub keep_secs: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelPruneParams {
    #[serde(default)]
    #[schemars(
        description = "Prune only this channel. Omit to prune every channel that has a `keep_secs`."
    )]
    pub channel: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StyleParams {
    #[serde(default)]
    #[schemars(
        description = "Rows to return, after ranking by score. Default 50, max 200. The reply states the true total before the cut."
    )]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GarbageParams {
    #[serde(default)]
    #[schemars(
        description = "Only rows scoring at least this (0-100). Default 60. The cut is applied after every filter; the reply states the true total."
    )]
    pub min_score: Option<f64>,
    #[serde(default)]
    #[schemars(
        description = "Age floor in days: no age points below it. Default 21. Above the floor the penalty is linear."
    )]
    pub age_min_days: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Age points per day after the floor. Default 0.3.")]
    pub age_points_per_day: Option<f64>,
    #[serde(default)]
    #[schemars(description = "Only rows with at most this many upvotes. Default 0 (never voted).")]
    pub max_votes: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Only rows with at most this many inbound linkers. Default 0.")]
    pub max_in_links: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Only rows with at most this many outbound targets. Absent = no bound."
    )]
    pub max_out_links: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Also score operational-log / dated-key / test-fixture / short-body shapes (+15; only when votes, inbound links and versions are all zero). Default false."
    )]
    pub include_text_classes: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Also include rows normally excluded outright: in a project preload, 5+ votes, or 3+ inbound links. Default false."
    )]
    pub include_protected: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Return the raw counters beside each row. Default true.")]
    pub include_evidence: Option<bool>,
    #[serde(default)]
    #[schemars(description = "Rows to return, after filtering. Default 50, max 200.")]
    pub limit: Option<usize>,
}

impl GarbageParams {
    pub fn args(self) -> crate::store::garbage::Args {
        use crate::store::garbage::{
            Args, DEFAULT_AGE_MIN_DAYS, DEFAULT_AGE_POINTS_PER_DAY, DEFAULT_LIMIT,
            DEFAULT_MIN_SCORE,
        };
        Args {
            min_score: self.min_score.unwrap_or(DEFAULT_MIN_SCORE),
            age_min_days: self.age_min_days.unwrap_or(DEFAULT_AGE_MIN_DAYS),
            age_points_per_day: self
                .age_points_per_day
                .unwrap_or(DEFAULT_AGE_POINTS_PER_DAY),
            max_votes: self.max_votes.unwrap_or(0),
            max_in_links: self.max_in_links.unwrap_or(0),
            max_out_links: self.max_out_links,
            include_text_classes: self.include_text_classes.unwrap_or(false),
            include_protected: self.include_protected.unwrap_or(false),
            include_evidence: self.include_evidence.unwrap_or(true),
            limit: self.limit.unwrap_or(DEFAULT_LIMIT),
        }
    }
}

// ---------------------------------------------------------------------------
// Record shelf (#342): occurrences and time-sensitive observations, not memories.
// ---------------------------------------------------------------------------

pub(super) const RECORD_APPEND_DESCRIPTION: &str = "\
Append ONE occurrence to the record shelf — a run, alert, dispatch, deploy, correction, or any \
other thing whose value is that it happened. A record is NOT a memory: it is found by time, \
source and subject (not by meaning), never enters memory search or the link graph, and is a \
buffer — `record_digest` reports and stamps it consumed, `record_prune` deletes it. Write ONE \
line in `summary` (<=500 chars); evidence goes in `detail`. Append-only: a correction is a new \
row. For a current TIME-SENSITIVE VALUE about a subject (PR head, deployed image, count) use \
`record_observe` instead.";

pub(super) const RECORD_OBSERVE_DESCRIPTION: &str = "\
Record a time-sensitive OBSERVATION about a subject — the current PR head SHA, deployed image \
tag, replica count, or any live value that can change without anyone editing a memory. Latest \
wins by `(source, subject)`; `record_latest` returns the current non-expired observation. Every \
observation carries `keep_until` (default 7 days) and fades automatically — no memory claim \
goes stale. Not a memory, not embedded, not semantically searched.";

pub(super) const RECORD_CLOSE_DESCRIPTION: &str = "\
Close a trace on the record shelf by appending a terminal `resolved` row on the same trace. \
Refuses a trace with no rows. A trace is also closed for digest once its latest row is terminal \
(ok/failed/skipped/resolved) or older than `hold_secs`.";

pub(super) const RECORD_LIST_DESCRIPTION: &str = "\
List record-shelf rows, newest first, filtered by source, kind, subject, trace, status, and a \
time window. `detail` is omitted unless `detail=true`; expired observations are omitted unless \
`expired=true`.";

pub(super) const RECORD_SEARCH_DESCRIPTION: &str = "\
Full-text search over the record shelf (summary/detail/subject). Its own index; it never \
searches memories and memory search never returns records. Expired observations are omitted \
unless `expired=true`.";

pub(super) const RECORD_LATEST_DESCRIPTION: &str = "\
Return the latest non-expired observation per `(source, subject)` — the cheap instrument for \
live state. Filter by source and/or subject; expired observations are gone.";

pub(super) const RECORD_DIGEST_DESCRIPTION: &str = "\
Consume the record shelf: return undigested occurrences whose trace is closed (latest row \
terminal, or older than `hold_secs`, default 86400) and stamp them `digested_at`. A live trace \
is held and never partially consumed; observations are not digested (they expire by \
`keep_until`). The reply always reports held rows/traces when zero — a zero with held rows is \
not a drained shelf.";

pub(super) const RECORD_PRUNE_DESCRIPTION: &str = "\
Delete digest-stamped occurrences and expired observations from the record shelf. Dry run \
unless `apply=true`; reports counts by source.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordAppendParams {
    #[schemars(
        description = "Which producer: alerts | pr-watch | dispatch | recess | cluster-watch | hygiene | maintenance | offsite | task."
    )]
    pub source: String,
    #[schemars(
        description = "What kind of occurrence: alert | run | dispatch | sitting | pass | deploy | correction | resolved."
    )]
    pub kind: Option<String>,
    #[schemars(description = "debug | info | warn | error | critical (default info).")]
    pub level: Option<String>,
    #[schemars(
        description = "ok | failed | skipped | firing | resolved (nullable). A terminal latest status closes the trace."
    )]
    pub status: Option<String>,
    #[schemars(description = "ONE line, <=500 chars. The evidence goes in `detail`.")]
    pub summary: String,
    #[schemars(description = "Evidence / play-by-play. Not returned by list/search unless asked.")]
    pub detail: Option<String>,
    #[schemars(description = "Optional machine-readable JSON payload.")]
    pub payload: Option<String>,
    #[schemars(description = "What it is about: a host, repo#issue, memory key.")]
    pub subject: Option<String>,
    #[schemars(description = "Groups one run/incident across rows; `record_close` closes it.")]
    pub trace: Option<String>,
    #[schemars(description = "Idempotency key for a retrying probe; unique per source.")]
    pub dedupe: Option<String>,
    #[schemars(description = "The memory key this record produced, if any.")]
    pub promoted: Option<String>,
    #[schemars(
        description = "UTC timestamp after which the row expires and may be pruned (YYYY-MM-DD HH:MM:SS)."
    )]
    pub keep_until: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordObserveParams {
    #[schemars(
        description = "Which producer/source owns this observation: deploy | pr-watch | config | alerts | task …"
    )]
    pub source: String,
    #[schemars(description = "Stable subject key, e.g. `brain/image`, `pr/192/head`.")]
    pub subject: String,
    #[schemars(description = "ONE line: the current value.")]
    pub value: String,
    #[schemars(description = "Optional evidence/detail.")]
    pub detail: Option<String>,
    #[schemars(
        description = "UTC timestamp when this observation expires (default now + 7 days)."
    )]
    pub keep_until: Option<String>,
    #[schemars(description = "Idempotency key for a retrying writer; unique per source.")]
    pub dedupe: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordCloseParams {
    #[schemars(description = "The trace to close.")]
    pub trace: String,
    #[schemars(description = "One-line resolution (default `resolved`).")]
    pub summary: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordListParams {
    pub source: Option<String>,
    pub kind: Option<String>,
    pub subject: Option<String>,
    pub trace: Option<String>,
    pub status: Option<String>,
    #[schemars(description = "Earliest `at`, inclusive (YYYY-MM-DD or YYYY-MM-DD HH:MM:SS).")]
    pub since: Option<String>,
    #[schemars(description = "Latest `at`, inclusive (YYYY-MM-DD or YYYY-MM-DD HH:MM:SS).")]
    pub until: Option<String>,
    #[schemars(description = "Rows to return (default 50, max 500).")]
    pub limit: Option<i64>,
    #[schemars(description = "Include the evidence `detail` (default false).")]
    pub detail: Option<bool>,
    #[schemars(description = "Include expired observations (default false).")]
    pub expired: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordSearchParams {
    #[schemars(description = "Words to search over summary/detail/subject.")]
    pub query: String,
    pub limit: Option<i64>,
    pub detail: Option<bool>,
    #[schemars(description = "Include expired observations (default false).")]
    pub expired: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordLatestParams {
    #[schemars(description = "Filter to one source.")]
    pub source: Option<String>,
    #[schemars(description = "Filter to one subject.")]
    pub subject: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordDigestParams {
    #[schemars(description = "Maximum rows to consume in this call (default 200, max 200).")]
    pub limit: Option<i64>,
    #[schemars(
        description = "A trace whose newest row is older than this many seconds counts as closed (default 86400)."
    )]
    pub hold_secs: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordPruneParams {
    #[schemars(description = "Actually delete (default false = dry run).")]
    pub apply: Option<bool>,
}

pub(super) const SHORT_TERM_CLAIM_DESCRIPTION: &str = "\
Claim ONE pending short-term item for consolidation. Store verb ONLY: no model, no key, no prompt, \
no schedule — the brain owns the worker and calls this order: `short_term_claim` (or \
`short_term_group_pull` for a group) → `short_term_neighbours` → write the memory row via \
`memory_upsert`/`memory_fold` → `short_term_receipt`. A row CREATED from an item MUST carry \
`origin = \"short_term:<id>\"` (#390 §4). \
Claim is atomic and oldest-first (`id ASC`), sets `status = grouped`, `claimed_at`, and \
`claimed_by = <proven pen>`; the calling reader's visibility applies (NULL audience = private to its \
author `pen:<pen>`). Only `kind = remember` is eligible; `forget` rows are executed with `short_term_forget`. Expired pending \
items are moved to `short_term_discard` with reason `expired`, never silently skipped. A grouped claim \
with no `filed_key` older than the hold returns to `pending` (crash recovery). Returns `{item}` (or \
`{item: null}` when nothing is claimable).";

pub(super) const SHORT_TERM_NEIGHBOURS_DESCRIPTION: &str = "\
Advisory long-term context for one short-term item id: the nearest LONG-TERM memories by semantic + \
lexical search over the item's information (reuses `memory_search`'s path and Reader visibility; no \
visits/audit bump, no writes). Returns `{item, neighbours}` with each neighbour's `key`, `title`, \
`snippet`, `via` (semantic/lexical/both), `distance`/`score` — enough to decide create/rewrite/discard, \
not a verdict. Expired rows are refused by id. Queue neighbours (other short_term rows) are pulled \
by `short_term_group_pull`. Order: claim → neighbours or group_pull → write the memory row via \
`memory_upsert`/`memory_fold` (a created row sets `origin = \"short_term:<id>\"`) → receipt. Store \
verb only: no model/key/prompt.";

pub(super) const SHORT_TERM_GROUP_PULL_DESCRIPTION: &str = "\
Pull ONE consolidation group: pick the oldest visible pending `kind = remember` seed past the hold \
(`short_term_hold_secs` config item, default 900s since `created`; an item inside the hold is not a \
seed), pull its pending queue neighbours via lexical `short_term_fts` terms and, when the \
`short_term_vec` table and an embedder are available, semantic cosine (each neighbour states \
`via` = lexical | semantic | both plus score/distance). Then mark the seed and every neighbour \
`status = grouped`, `group_id = stg-<seed id>-<UTC YYYYMMDDHHMMSS>`, `claimed_at = now`, \
`claimed_by = <proven pen>` in ONE IMMEDIATE transaction. Already claimed/grouped, expired, hidden \
and `kind = forget` rows are never pulled; the seed always joins alone if no neighbour matches. \
Returns `{group_id, items, stale_claims, expired, lexical_error, semantic_error}` (counts are 0 after \
the pull's recovery/sweep); `lexical_error` and `semantic_error` are separate fields so \"no neighbours\" and \"lookup failed\" are distinguishable. An empty group \
(no eligible seed) is not an error. Order: `short_term_group_pull` → write memory via \
`memory_upsert`/`memory_fold` with `origin = \"short_term:<id>\"` → `short_term_receipt` per item. \
Store verb only: no model/key/prompt/schedule.";

pub(super) const SHORT_TERM_GROUP_PEEK_DESCRIPTION: &str = "\
READ-ONLY gate for the consolidator script: look for ONE due consolidation group exactly as \
`short_term_group_pull` would pick it (oldest visible pending `kind = remember` seed past the hold, \
plus same-`about` / lexical / close-semantic pending neighbours; max_distance is the session \
default) WITHOUT claiming, recovering, sweeping or changing any row. Returns `{group_id: null, \
items, stale_claims, expired, lexical_error, semantic_error}`: `items` is empty when no seed is due, \
while `stale_claims` counts grouped un-filed claims older than the claim hold and `expired` counts \
expired pending/grouped items — a pull would recover/sweep them. Used by a cheap every-minute gate \
to decide whether an LLM worker should be woken (items non-empty OR stale_claims>0 OR expired>0); \
the worker then calls `short_term_group_pull` to recover/sweep, claim and process the group(s).";

pub(super) const SHORT_TERM_GROUP_DESCRIPTION: &str = "\
Read one short-term consolidation group by `group_id`, visible-scoped and oldest first (`id ASC`), \
with the full queue row fields. Read-only: no writes, no visits/audit. Use after \
`short_term_group_pull`, then write memory via `memory_upsert`/`memory_fold` with \
`origin = \"short_term:<id>\"`, then `short_term_receipt` per item.";

pub(super) const SHORT_TERM_RECEIPT_DESCRIPTION: &str = "\
Record what ONE claimed short-term item became: `outcome` is `create` | `rewrite` | `discard`. Write the \
memory row FIRST through the existing store path (`memory_upsert`/`memory_fold`), and set \
`origin = \"short_term:<id>\"` on a row created from the item (#390 §4); this verb never writes memory \
rows. `create`/`rewrite` require `filed_key` naming an existing memory row the caller can read (a \
receipt for a missing row is refused) and set `status = filed`, `filed_key`, `receipt`, `resolved_at`. \
`discard` requires `reason` and MOVES the item to `short_term_discard` (kept searchable by its words \
via FTS). A claimed item past its expiration is moved to `short_term_discard` with reason `expired`. \
Guard: only the proven pen holding the claim (`claimed_by`) or an ancestor may receipt; an \
unclaimed, already-filed, or stale claim (older than the hold) is refused with a named reason. Non-visible \
callers get a uniform not-found. One item at a time. Order: claim/group_pull → neighbours → write → receipt.";

pub(super) const SHORT_TERM_LIST_DESCRIPTION: &str = "\
List short-term queue rows visible to the caller, oldest first (`id ASC`), with id, about, facts, tags, \
information (derived searchable text), pen, kind, audience, expiration, created, status, claimed_at, \
claimed_by, encoded_at and age_s. Filter \
`status` = `pending` (default) | `grouped` | `filed`, and `limit` (default 50, max 500). Expired rows \
are omitted; this read is READ-ONLY (no writes, no visits/audit) — claim runs the expired/stale sweep. \
Other pens' private rows are not returned (NULL audience = private to author `pen:<pen>`). Worker order: \
claim/group_pull → neighbours → write memory via `memory_upsert`/`memory_fold` with \
`origin = \"short_term:<id>\"` on a created row → receipt.";

pub(super) const SHORT_TERM_REPORT_DESCRIPTION: &str = "\
The weekly OUT-OF-BAND read of the short-term queue for the last `days` (default 7, max 365): a \
read-only report the brain's weekly schedule calls; the store exposes the data, the brain writes \
the report. Reader-scoped with the same audience rule as `short_term_list` (NULL audience = \
private to author `pen:<pen>`). Returns `window {days, since, until}`; `discard {count, by_reason, \
sample, total_relearned, relearned_rows}` where count/by_reason/total_relearned cover visible \
discard rows discarded in the window, sample has up to `sample_limit` (default 10, max 100) newest \
rows with id/about/facts/tags/information/pen/kind/reason/discarded_at/relearn_count/last_relearned_at/receipt, \
total_relearned counts relearning matches in the window (later `learn` calls matching a \
discarded item's visible content words; a hit increments and flags the discard row, never \
re-enqueues) and relearned_rows counts distinct discard rows matched in the window; `refusals \
{count, over_cap_count, accepted_count, rate, over_cap_rate, by_size_bucket}` covers remember \
refusals in the window, with accepted_count counting visible short-term learn items created in the window \
(queue + discard), rate = count / (count + accepted_count) and over_cap_rate = over_cap_count / \
(count + accepted_count) (null when there were no attempts), and fixed char buckets `0`, `1-50`, \
`51-100`, `101-150`, `151-200`, `201-250`, `251+`; `latency {filed_count, p50_seconds, \
p90_seconds}` for visible learn rows filed in the window (created to resolved_at, nearest-rank \
percentiles, null when none); `queue {pending, oldest_pending_age_s, grouped, discarded, \
groups_of_one}` is the current visible snapshot: live pending/grouped learn rows excluding \
expired, age of oldest pending, all-time visible discarded learn rows, and currently grouped \
groups holding exactly one visible item. No writes, no visits/audit.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermReportParams {
    #[schemars(description = "Window length in days (default 7, min 1, max 365).")]
    pub days: Option<i64>,
    #[schemars(description = "Discard sample rows to include (default 10, min 1, max 100).")]
    pub sample_limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermClaimsParams {}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermGroupPullParams {
    #[schemars(
        description = "Maximum queue neighbours to pull beside the seed (default 8, max 50)."
    )]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermGroupParams {
    #[schemars(description = "The group_id returned by short_term_group_pull.")]
    pub group_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermNeighboursParams {
    #[schemars(description = "The short-term item id (the `id` short_term_claim returned).")]
    pub id: i64,
    #[schemars(description = "How many long-term neighbours to bring back (default 8, max 50).")]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermReceiptParams {
    #[schemars(description = "The claimed short-term item id.")]
    pub id: i64,
    #[schemars(description = "create | rewrite | discard")]
    pub outcome: String,
    #[schemars(
        description = "Required for create/rewrite: the existing memory key this item became; must be a row the caller can read."
    )]
    pub filed_key: Option<String>,
    #[schemars(description = "Required for discard: why the item was dropped.")]
    pub reason: Option<String>,
    #[schemars(description = "Optional receipt text recorded on the row.")]
    pub receipt: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermListParams {
    #[schemars(description = "pending (default) | grouped | filed")]
    pub status: Option<String>,
    #[schemars(description = "Rows to return (default 50, max 500).")]
    pub limit: Option<usize>,
}

pub(super) const LEARN_DESCRIPTION: &str = "\
Learn one or more facts about ONE thing: `about` is required and names the entity, place, \
location or thing the facts are about; `facts` is one or more facts (a list, or a \
newline-separated string), each up to 250 characters; optional `tags` (max 8) and optional UTC \
`expiration` (YYYY-MM-DD HH:MM:SS). Enqueues a pending short-term item for later filing; creates \
no memory row. Over the cap it refuses instead of truncating: split the long fact.";

fn deserialize_facts<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Facts {
        One(String),
        Many(Vec<String>),
    }
    match Facts::deserialize(deserializer)? {
        Facts::One(raw) => Ok(raw
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()),
        Facts::Many(list) => Ok(list),
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LearnParams {
    #[schemars(
        description = "Required. What the facts are about — the entity, place, location or thing (a short phrase, not a page)."
    )]
    pub about: String,
    #[schemars(
        description = "One or more facts about `about`: one fact per list item (a newline-separated string is also accepted), each up to 250 characters."
    )]
    #[serde(deserialize_with = "deserialize_facts")]
    pub facts: Vec<String>,
    #[schemars(description = "Optional UTC expiry for the short-term item (YYYY-MM-DD HH:MM:SS).")]
    pub expiration: Option<String>,
    #[schemars(
        description = "Optional tags for the subject/facts (max 8); the store normalises them."
    )]
    pub tags: Option<Vec<String>>,
}

pub(super) const FORGET_DESCRIPTION: &str = "\
Forget ONE memory: pass its memory key, or free text that resolves lexically to exactly one \
visible live memory. The target is resolved and the caller's delete authority (owner / audience / \
protected lease) is checked at enqueue; a queued intent is not authority and is re-checked at \
execution. The forget item stores the target key and the expected title+body content hash. Zero \
matches are discarded immediately with reason `no such target`; multiple matches are refused \
naming the candidate keys. Returns `{id, status: \"pending\", target_key}` or a discarded outcome \
`{id, status: \"discarded\", reason: \"no such target\"}`.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgetParams {
    #[schemars(
        description = "A memory key, or free text naming one live memory visible to the caller."
    )]
    pub information: String,
}

pub(super) const SHORT_TERM_FORGET_DESCRIPTION: &str = "\
Execute ONE pending `kind = forget` short-term item by id. Re-checks the requesting pen's delete \
authority over the target (owner / audience / protected live lease), then the target's current \
title+body hash against the hash recorded at enqueue. Missing target: the item moves to \
`short_term_discard` with reason `no such target` (status `discarded`). Authority lost or target \
changed: refused with a named reason, the item moves to `short_term_discard` with that reason, and \
the current memory text is NOT deleted (status `refused`). Otherwise the memory is deleted through \
the existing delete path (history/versions preserved) and the short-term item is marked `filed` with \
`filed_key` = removed key and the receipt in the same transaction (status `removed`, `removed_key`). \
Forget items are never grouped by `short_term_group_pull` and never claimed by `short_term_claim`.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShortTermForgetParams {
    #[schemars(description = "The pending forget short-term item id.")]
    pub id: i64,
    #[schemars(description = "Optional receipt text recorded on the item.")]
    pub receipt: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecheckParams {
    #[schemars(description = "The memory key to confirm rechecked.")]
    pub key: String,
    #[serde(default)]
    #[schemars(
        description = "Optional note appended after the date. The version note always names today's date; omitted gives `rechecked <date>, still true`."
    )]
    pub note: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Next recheck deadline (`YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`). Omit or pass an empty string to clear the deadline."
    )]
    pub recheck_by: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeParams {
    #[schemars(description = "The memory key the edge starts from (the claim's author row).")]
    pub from: String,
    #[schemars(
        description = "The target key, memory or `prj:<key>` project. It must exist and be visible to the proven pen."
    )]
    pub to: String,
    #[schemars(
        description = "Typed edge vocabulary: `see`, `supersedes`, `part-of`, `contradicts`."
    )]
    pub rel: String,
    #[serde(default)]
    #[schemars(
        description = "Remove this edge instead of asserting it. Same write authority and protected-lease boundary."
    )]
    pub remove: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgesParams {
    #[serde(default)]
    #[schemars(description = "Optional key: only edges touching this key in either direction.")]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(description = "Optional rel filter: see | supersedes | part-of | contradicts.")]
    pub rel: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecheckDueParams {}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContradictionsParams {}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffParams {
    #[schemars(description = "The memory key whose current text and record are compared.")]
    pub key: String,
    #[serde(default)]
    #[schemars(
        description = "How many recent versions to place beside current text (default 5, max 50)."
    )]
    pub n: Option<usize>,
}
