use super::*;
use crate::wire::search::Field;

pub(super) const REEMBED_DESCRIPTION: &str = "\
Queue every stored document that needs (re-)embedding, and rebuild the derived index. Needed when \
the encoder changes — a different model, projection or dimension — because the vector table's width \
is fixed when it is created, and the store refuses to reinterpret stored vectors rather than hand \
back wrong neighbours. It also re-parses every body to rebuild the `[[link]]` graph, whose edges are \
computed at write time and so do not follow a parser change on their own. It repairs a torn index \
too: a document with no vector is queued, and the index is what says so — nothing on the row claims \
it was indexed. The rows (`memory` — keys, tags, titles, bodies) are the source of truth; everything this \
touches is derived, so nothing written can be lost and re-running it is harmless. It is a \
PRODUCER, not an embedder: it returns immediately with `{queued: N}` and a background worker \
embeds the documents one at a time, so a rebuild is no longer an hour-long write outage. A second \
run reports zero when vectors are current. Only a dimension change still blocks, and only for the \
table's drop and recreate.";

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
not `recess`). A subject is the primary person, place, or thing that the memory is about. A subject normally has many memories — before passing or minting a `subject_key`, call `subject_search` and reuse the matching existing key rather than coining a near-duplicate; the reply reports `subject_created` when a new subject was minted. Keys are UNDATED addresses — put dates in \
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
The same reply carries `body_chars` (stored body length), `links` (only the `[[...]]` edges this \
write created; empty when none), `subject_id`, `subject_key`, and `subject_created` (true when an \
explicit `subject_key` minted a new subject). \
PROVENANCE: pass `from_record: <record id>` when promoting a record-shelf row to a memory; the id \
must name an existing record at write time, is stored in the `from_record` column, echoed in the \
reply, and survives later pruning of the record. On merge/fold the keeper keeps its OWN \
`from_record` (two stamps are never merged). PROJECT MEMORIES: a project is an ordinary memory \
tagged `project` plus `status:<todo|active|paused|done|aborted>`; its body is `## Goal`, `## State`, \
`## Fields` with `start_date:`, `end_date:` lines; members carry `prj:<key>`. `memory_upsert` \
never matches by vector, never accepts `group_id`/`facts`/`sync_embed`, and never embeds \
synchronously: attach a subject only with an explicit `subject_key`/`subject_id`, and use the \
consolidator-only `subject_filing` verb when filing a group with centroid matching and a \
synchronous memory vector.";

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
recoverable source — collapse into ONE row that cites it), `contradiction` (same identifier with \
incompatible claims on a named field such as status or event — NEVER merge: the later row \
supersedes, verify the newer measurement by re-running it, then delete the older row), `distinct` \
(close by embedding, different by content: report and move on). Each pair \
carries `shared_identifiers`, `title_jaccard` and `same_mechanism` as separate signals, never a \
blended score. `plan: true` returns the merge plan instead: keeper/absorbed steps for `duplicate` \
only, and a refusal with its reason for every other pair. ★ The reply carries `see_also`, naming the \
store's adjudication note: read that key BEFORE opening two bodies. `class` is a hint, not a verdict, \
and `distinct` is where real duplicates hide. An empty list means no pair was found, never that the \
store is clean.";

pub(crate) const DUPES_LIMIT: usize = 50;

pub(super) const SEARCH_DESCRIPTION: &str = "\
Hunt memory by meaning (`query`) or by literal (`pattern`) — semantics reach sense; `pattern` reaches \
a half-remembered string (a key, a filename, an error). `mode` reads `pattern` as `literal` (a \
substring, the default) or `regex`. Both legs and the filters intersect (all must hold); omit all to \
filter the whole store. `created_after`/`created_before` and `updated_after`/`updated_before` are ISO \
windows over the timestamps (`updated_after` is the \"what changed since I last woke\" filter). Hits \
carry `key`, `via` (which leg — `semantic`/`lexical`/`both`/`listing` — found the row), \
`subject_key` and `subject_id` by default (`subject_key` is the subject's key, or the memory key \
for a legacy row; reuse the `subject_key` from the hit you just read in `learn()`, and if new a \
short slug like jane-doe); `fields` adds more, body never. Filter by `subject_key` \
(subject_id join or legacy memory.key raw equality; queryless = everything about that subject; \
unknown memory-side key -> empty; provisional rows match their own normalised subject_key or \
subject_id). When a `query` matches unfiled short-term items, a \
`short_term` section returns them each marked `provisional: true` (up to `k`, capped at 10): an \
unfiled item is not a claim and may be merged or discarded; when there are none the section is \
absent. `memory_get` \
the hit(s) you'll use; a known `key` goes straight there. Nothing fits? Widen — raise `k`, loosen \
`max_distance`.";

pub(super) const MERGE_DESCRIPTION: &str = "\
Integrate one redundant memory about the SAME tightly scoped subject into another and delete it — \
never concatenate distinct subjects into a page; split a page instead. Every line of `from`'s body that `into` does not \
already carry is appended to `into` VERBATIM — nothing is lost, nothing is paraphrased — then every \
`[[from]]` reference is repointed at `into` (bodies and the `[[…]]` graph) and `from` is deleted. `into` SURVIVES: name the keeper as `into`, because you are judging \
which of the two is the stronger memory. Lines `into` already carries are not appended, so a merge \
REMOVES redundancy — that is what it is for, and a merge that only ever appends is the thing this \
replaces. The survivor takes the EARLIER `keep_until` of the two — absorbing an expiring body into a \
permanent one would launder the promise its author made. Fold the prose yourself first (an ordinary \
upsert) when you want the survivor to read as one thing rather than as an append: nothing is then missing, `integrated` comes back empty, and the \
call has nothing to integrate. Returns `integrated` — the lines it appended on your behalf — so the fold it \
made for you is visible. Both keys must exist: a merge into a typo would destroy the source. To \
discard prose on purpose use `memory_delete`: a merge integrates, a delete discards. Reports what moved.";

pub(super) const FOLD_DESCRIPTION: &str = "\
Fold one redundant memory's lines about the SAME tightly scoped subject into another WITHOUT deleting the source and WITHOUT needing write \
authority on the keeper. This is the cross-pen maintenance verb: `memory_merge` is a PATCH, so it \
needs the survivor's write authority, and two sibling pens can never tidy each other's rows with \
it. A fold can only APPEND — it cannot change the keeper's title, tags, or any line it \
already carries — and it still needs the keeper's lease if it is PROTECTED. The keeper takes the EARLIER `keep_until` of the two — a fold must not launder an expiring \
body into a longer life. It records `edited_by` (the pen that folded) and the absorbed key, and it \
names both in its report. It never deletes `from` and never repoints `[[links]]`. It requires a PROVEN pen: an append nobody is named for is \
indistinguishable from a mistake, so an unproven caller is refused rather than recorded with no \
actor. It is not for growing a keeper into a page: if the two rows answer different questions, \
keep them separate and link them. If the keeper already carries every line, it says so and writes nothing \
rather than paraphrasing. Use `memory_merge` when you DO hold the survivor and want the source gone.";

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
        description = "One key's history to erase. It must have NO live row of that kind — delete the row first, which snapshots it, then erase the history. With no `type`, erases the key's history of both kinds."
    )]
    pub key: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Erase the history of EVERY key whose memory row is gone — the pile a delete leaves behind. One transaction; reports how many keys and versions went."
    )]
    pub orphans: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Retention policy: keep the newest N versions per key and erase the rest. N must be at least 1; protected leases refuse keys, and refused keys are reported."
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
        description = "Stable slug naming the CLAIM (what the row says), not the broad subject — a subject is the primary person, place, or thing that the memory is about, and normally has many memories. Reuse patches that memory; a new key is created."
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
        description = "Credit this write to one of your OWN DESCENDANTS — a finger doing the work — instead of yourself. The store checks that it is below you: parentage is the grant. `asserted_by` names the descendant; you remain the acting pen. Omit to write as yourself."
    )]
    pub as_pen: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "`keep_until` is a promise the store keeps: after that instant the row is gone from the live store — no read returns it, no version survives it, no tombstone remembers its key, and the queue cannot re-embed it. It is not gone from the world: the consistent snapshot holds it for up to 6 hours and the daily off-cluster backup for up to 7 days (168h TTL), and this store promises nothing beyond that window. A UTC timestamp `YYYY-MM-DD HH:MM:SS`; a bare date is refused. Set it at write time; extend by upserting again with a later stamp, or clear it with an empty string."
    )]
    pub keep_until: Option<String>,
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
    #[serde(default)]
    #[schemars(
        description = "Explicit existing subject id; mutating writes require the subject to exist. Omit to attach by `subject_key` or leave unattached."
    )]
    pub subject_id: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Subject (identity) key the memory is about: attach this row to an existing subject (or a legacy memory key, which is backfilled on touch), or mint a new subject with that key. A subject is the primary person, place, or thing that the memory is about. A subject normally has many memories — call `subject_search` first and reuse the matching existing key rather than coining a near-duplicate; the reply reports `subject_created` when a new subject was minted. Omit to leave the row unattached (`subject_id` null); a subject is never invented from the memory's own key. On rewrite, an existing row keeps its `subject_id`; a legacy null row attaches to the named subject (or mints it) instead of staying null."
    )]
    pub subject_key: Option<String>,
}

pub(super) struct UpsertParts {
    pub patch: store::Patch,
}

impl UpsertParams {
    pub(super) fn into_parts(self) -> UpsertParts {
        UpsertParts {
            patch: store::Patch {
                acted_by: None,
                key: self.key.map(|k| crate::names::Key::slug(&k)),
                title: self.title,
                body: self.body,
                source: self.source,
                asserted_by: None,
                origin: self.origin,
                tags: self.tags,
                keep_until: self.keep_until,
                from_record: self.from_record,
                version_note: self.version_note,
                expected_version: self.expected_version,
                force: self.force.unwrap_or(false),
                subject_key: self.subject_key,
                subject_id: self.subject_id,
            },
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubjectFilingParams {
    #[serde(default)]
    #[schemars(
        description = "Stable slug naming the CLAIM (what the row says), not the broad subject. Reuse patches that memory; a new key is created."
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
        description = "Where this came from, when it is NOT you: a URL, a file, a command, `my inference`. Omit when you are the origin."
    )]
    pub origin: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Aspects of the subject, e.g. storage, gotchas. Omit to keep the stored tags; `[]` clears them."
    )]
    pub tags: Option<Vec<String>>,
    #[serde(default, rename = "as")]
    #[schemars(
        description = "Credit this write to one of your OWN DESCENDANTS instead of yourself. Omit to write as yourself."
    )]
    pub as_pen: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "UTC `keep_until` promise; extend or clear with an empty string. See `memory_upsert`."
    )]
    pub keep_until: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "The record shelf row (`record.id`) this memory is being promoted from."
    )]
    pub from_record: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Why THIS change — recorded beside the version this write creates.")]
    pub version_note: Option<String>,
    #[serde(default)]
    #[schemars(description = "Bypass the write gates. See `memory_upsert`.")]
    pub force: Option<bool>,
    #[serde(default)]
    #[schemars(
        description = "Write only if the memory is STILL at this `version`; a mismatch returns `status: conflict`."
    )]
    pub expected_version: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Explicit existing subject id. With matching disabled, or when no centroid matches, this exact fallback binds the row; invalid ids are refused."
    )]
    pub subject_id: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Explicit subject key fallback (existing/legacy keys reused; new keys must be valid slugs). With matching disabled only this or `subject_id` may bind, and no generated slug is minted."
    )]
    pub subject_key: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "The short-term `group_id` whose facts seed the combined subject embedding. Pass this or `facts`, not both."
    )]
    pub group_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_facts")]
    #[schemars(
        description = "Facts (list, or newline-separated string) whose mean embedding seeds subject matching. Pass this or `group_id`, not both."
    )]
    pub facts: Option<Vec<String>>,
}

pub(crate) struct SubjectFilingParts {
    pub patch: store::Patch,
    pub credit: Option<String>,
    pub request: store::subject::filing::Request,
}

impl SubjectFilingParams {
    pub(crate) fn into_parts(self) -> SubjectFilingParts {
        let request = store::subject::filing::Request {
            group_id: self.group_id,
            facts: self.facts.unwrap_or_default(),
            subject_key: self.subject_key.clone(),
            subject_id: self.subject_id,
            k: None,
        };
        SubjectFilingParts {
            credit: self.as_pen,
            request,
            patch: store::Patch {
                acted_by: None,
                key: self.key.map(|k| crate::names::Key::slug(&k)),
                title: self.title,
                body: self.body,
                source: self.source,
                asserted_by: None,
                origin: self.origin,
                tags: self.tags,
                keep_until: self.keep_until,
                from_record: self.from_record,
                version_note: self.version_note,
                expected_version: self.expected_version,
                force: self.force.unwrap_or(false),
                subject_key: self.subject_key,
                subject_id: self.subject_id,
            },
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubjectMatchParams {
    #[serde(default)]
    #[schemars(
        description = "The short-term `group_id` whose facts seed the combined embedding. Pass this or `facts`, not both."
    )]
    pub group_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_facts")]
    #[schemars(
        description = "Facts (list, or newline-separated string) whose mean embedding seeds subject matching. Pass this or `group_id`, not both."
    )]
    pub facts: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(
        description = "Fallback subject key when no centroid is a high-confidence match; existing or legacy keys are reused, new keys must be valid slugs."
    )]
    pub subject_key: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Fallback existing subject id when no centroid is a high-confidence match."
    )]
    pub subject_id: Option<i64>,
    #[serde(default)]
    #[schemars(description = "Most candidate subjects to return (default 5, max 50).")]
    pub k: Option<usize>,
}

impl SubjectMatchParams {
    pub(super) fn into_request(self) -> store::subject::filing::Request {
        store::subject::filing::Request {
            group_id: self.group_id,
            facts: self.facts.unwrap_or_default(),
            subject_key: self.subject_key,
            subject_id: self.subject_id,
            k: self.k,
        }
    }
}

pub(super) const SUBJECT_MATCH_DESCRIPTION: &str = "\
Find the subject a consolidation group's facts are about by embedding similarity against maintained \
subject centroids. Seed with `group_id` (the short-term group's fact vectors, encoding missing ones \
on demand) or `facts` directly; the store returns the combined L2-normalised embedding, the top-k \
nearest subjects with cosine `distance`, `key` and live `memory_count`, and the filing decision. \
The kill switch `subject_match_enabled` is OFF by default (only exact `true`/`1` enables it). When \
OFF, this read is candidates/evidence only: `high_match=false`, `basis=disabled`, `chosen_id=null`, \
and `would_create` comes from exact lookup of a provided `subject_key`/`subject_id` only; no \
centroid bind and no generated slug. When ON, both `subject_high_match_max_distance` and \
`subject_high_match_min_margin` are REQUIRED config values with no defaults (missing or unparseable \
refuses the call naming the key); a high-confidence match has top distance <= max AND runner-up \
margin >= min and chooses the top subject (`basis: embedding_match`). Otherwise the decision falls \
back in order to provided `subject_id`, then non-empty `subject_key` (exact lookup first, legacy \
memory keys accepted, new keys validated as slugs), then a validated slug generated from the facts \
(exact collision lookup first); `would_create` says whether the chosen subject still needs minting. \
Read-only: no mints and no writes; use consolidator-only `subject_filing` to file and embed \
synchronously.";

pub(super) const SUBJECT_FILING_DESCRIPTION: &str = "\
Consolidator-only filing write: create or rewrite ONE memory row and bind its subject by centroid \
matching. This is the ONLY verb that accepts `group_id` (the short-term group's fact vectors, \
encoding missing ones on demand) or `facts` directly; generic `memory_upsert` rejects them and \
never matches by vector or embeds synchronously. With `subject_match_enabled` OFF (the default), \
no vector bind and no generated slug: only an explicit `subject_key` or `subject_id` may resolve; \
otherwise the row is left with `subject_id=null` and the reply reports `would_create=true`, \
`basis=disabled`. With it ON, both threshold config keys are required with no defaults; a \
high-confidence centroid match wins (`basis=embedding_match`), else provided `subject_key`/\
`subject_id`, else a validated slug generated from the facts. The written memory vector is stored \
synchronously and its queued encode row is removed so the async worker cannot overwrite it; the \
subject centroid refreshes immediately; the reply carries `subject_match` evidence, `embedding`, \
`queued: false`, `indexed: true`, and a content-free consolidator audit row records candidate \
subject keys+distances, chosen key/basis and `subject_created`. If the embedder is unavailable, no \
subject is created or guessed: an explicit key/id is used, otherwise the row abstains with \
`subject_id=null` and stays queued for the async worker.";

fn deserialize_opt_facts<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error>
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
    Ok(match Option::<Facts>::deserialize(deserializer)? {
        None => None,
        Some(Facts::One(raw)) => Some(
            raw.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
        ),
        Some(Facts::Many(list)) => Some(list),
    })
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubjectSearchParams {
    #[serde(default)]
    #[schemars(
        description = "Case-insensitive substring to match against existing subject keys (e.g. `james` finds `james` and `james-blackwell`). Omit to list every subject."
    )]
    pub query: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Case-insensitive prefix to match against existing subject keys. Combine with `query` when needed."
    )]
    pub prefix: Option<String>,
    #[serde(default)]
    #[schemars(description = "Most subjects to return (default 50, max 500).")]
    pub limit: Option<usize>,
}

pub(super) const SUBJECT_MERGE_DESCRIPTION: &str = "\
Join one or more subjects into one identity. `from` is one subject key or an array of subject keys; \
`into` is the surviving subject key, either an existing subject or a new slug to create. Every memory \
attached to each source subject is retargeted to `into`, pending short-term items follow, each source \
subject row is deleted, and the surviving centroid refreshes in ONE transaction. Use this to collapse \
overly specific subjects into a broader identity: keep subjects general and split only when needed. \
Protected memories require their live lease. Refuses `into` in `from`, a missing source, or a new key \
that collides with an existing memory key. Records a consolidator decision row (action=subject_merge).";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubjectMergeParams {
    #[schemars(
        description = "One source subject key or several: the identities to absorb. Each must exist and none may equal `into`."
    )]
    pub from: OneOrMany,
    #[schemars(
        description = "The surviving subject key: an existing subject, or a new slug to mint. Memories, pending short-term items and the refreshed centroid land here."
    )]
    pub into: String,
}

pub(super) const SUBJECT_SPLIT_DESCRIPTION: &str = "\
Split named memories out of one subject into a NEW subject identity. `key` is the existing source \
subject, `new_key` is a new subject slug, and `keys` is one memory key or an array of memory keys to \
move; every named memory must currently belong to the source subject. All named memories move in ONE \
transaction and both centroids refresh. The source must keep at least one memory: to retarget every \
memory use subject_merge into the new key. Use this only when a broad subject genuinely holds two \
identities; keep the general subject until then. Protected memories require their live lease. Refuses \
an existing new_key, a new key that collides with an existing memory key, and a split that empties the \
source. Records a consolidator decision row (action=subject_split).";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubjectSplitParams {
    #[schemars(description = "The existing source subject key that keeps the remaining memories.")]
    pub key: String,
    #[schemars(
        description = "New subject slug for the split-off identity. Must not already exist and must not equal an existing memory key."
    )]
    pub new_key: String,
    #[schemars(
        description = "Memory keys to move out of the source subject: one key or an array. Each must belong to the source subject."
    )]
    pub keys: OneOrMany,
}

pub(super) const SUBJECT_SEARCH_DESCRIPTION: &str = "\
A subject is the primary person, place, or thing that the memory is about. A subject normally has \
many memories. List existing subjects with `id`, `key` and `memory_count`, most-attached first. \
Filter with `query` (case-insensitive substring on the key) and/or `prefix` (case-insensitive key \
prefix); cap with `limit` (default 50, max 500). CALL THIS BEFORE minting a new `subject_key` in \
`memory_upsert` or `learn`: search by the person, place or thing, then reuse the matching existing \
key instead of coining a near-duplicate (`james` vs `james-blackwell`, `stet-health` vs \
`james-health`). For consolidator filing, `subject_match` finds candidates semantically by subject \
centroid embedding. Read-only.";

pub(super) const SEMANTIC_SEARCH_DESCRIPTION: &str = "\
Search the store's memories by meaning, or the GRAVEYARD of deleted documents when `deleted` is \
true. Live and deleted results are never merged — a tombstone hit gives `type`/`key`/`distance`/\
`deleted_at` and no body, because a deleted document is a name to look up rather than text to read \
(`memory_history KEY` holds what it said). `memory_search` is the filterable alias.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticSearchParams {
    #[serde(default)]
    #[schemars(description = "Phrase to hunt with, matched against each document's embedding.")]
    pub query: Option<String>,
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
        description = "Filter to ONE subject (identity): rows whose subject_id matches that subject_key, OR legacy rows whose memory.key equals subject_key (raw equality). Works with or without `query` (no query = list everything about that subject); unknown key returns empty on the memory side; the provisional short-term section matches pending rows by their own normalised subject_key or subject_id (an unknown key may still return its own queued rows). Reuse the `subject_key` from the hit you just read; if new, a short slug like jane-doe."
    )]
    pub subject_key: Option<String>,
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
        description = "Only rows at least this many days old (derived from `created`; ISO windows remain `created_after`/`created_before`)."
    )]
    pub min_age_days: Option<u32>,
    #[serde(default)]
    #[schemars(description = "Case-insensitive substring, scoped to the TITLE field only.")]
    pub title: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Refused on memory_search: project status is the `status:<value>` tag, filtered with `tags`."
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
and it never changes the title, tags or an existing line, and it KEEPS the stored \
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
        description = "The new key (slug). The rename refuses a key that already exists, and never merges. Links follow the row in one transaction; versions stay addressed under the old key."
    )]
    pub new_key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FoldParams {
    #[schemars(description = "The key whose lines are appended to `into`. It is NOT deleted.")]
    pub from: String,
    #[schemars(
        description = "The key that gains the lines. Its title and tags are untouched; only its body grows, by the lines of `from` it does not already carry."
    )]
    pub into: String,
}

pub(super) const SPLIT_DESCRIPTION: &str = "\
Split one memory into scoped parts in ONE transaction while the source key becomes the HUB. Each \
part needs its own new `key`, `title` and `body`; `tags` is optional and defaults to the source's \
tags. The source row is rewritten as a short index linking every part (its previous body is kept as \
a version with note `split into <keys>`), and each part is written through the existing store path \
with the source keep_until, version note `split from <source>`, a link back to the hub \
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
        description = "The config item's name to REMOVE. If the item is already absent the call is a no-op that reports `absent`. Case is folded."
    )]
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigSetParams {
    #[schemars(
        description = "The config item's name. It must ALREADY exist: define it with `config_define` first."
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
                       item."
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
        description = "Advisory. Authority is the PROVEN pen compared with the lease holder: the holder may always release, and an ANCESTOR of the holder may release with a `reason`. The value here is history and cannot grant reach you do not have."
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
pub struct TagsMergeParams {
    #[schemars(description = "The tag to replace (normalized; must exist on at least one row).")]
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
pub struct ChannelWaitParams {
    #[serde(default)]
    #[schemars(
        description = "Return messages from other pens with `seq` greater than this. Omit to start at the current head; `0` replays the log."
    )]
    pub after: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Seconds to wait for something to arrive (default 0 = answer now, max 25). A wait does not move the read position; call `channel_history` to read."
    )]
    pub timeout_secs: Option<u64>,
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
        description = "Also include rows normally excluded outright: 5+ votes or 3+ inbound links. Default false."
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
`short_term_group_pull` for a group) → `short_term_neighbours` → `subject_match` (embedding-based \
subject reuse/filing) → write the memory row via consolidator-only `subject_filing` with \
`group_id`/`facts` (or `memory_fold`) → `short_term_receipt`. A row CREATED from an item MUST carry \
`origin = \"short_term:<id>\"` (#390 §4). \
Claim is atomic and oldest-first (`id ASC`), sets `status = grouped`, `claimed_at`, and \
`claimed_by = <proven pen>`. Only `kind = remember` is eligible; `forget` rows are executed with `short_term_forget`. Expired pending \
items are moved to `short_term_discard` with reason `expired`, never silently skipped. A grouped claim \
with no `filed_key` older than the hold returns to `pending` (crash recovery). Returns `{item}` (or \
`{item: null}` when nothing is claimable).";

pub(super) const SHORT_TERM_NEIGHBOURS_DESCRIPTION: &str = "\
Candidate long-term memories for one short-term item's GROUP (all queue rows sharing its \
group_id, or just the item when ungrouped; no assertions/writes/visits). Sources: exact \
`subject_id` join (primary), per-fact semantic KNN over the memory index (top-4 per queue fact, \
max_distance 0.52, deduped by key keeping min distance), `affects` hints by key, and tag overlap \
as a hint/rerank count (metadata only, never identity). No subject-embedding KNN here and no \
subject_key-string KNN — use `subject_match` for centroid-based subject filing identity. The union is capped at 10 shown rows, with slots reserved for \
anchor-passing candidates so a distance-first sort never cuts the row the consolidator would \
link to. Each neighbour carries `key`, `title`, `tags`, `chars`, `snippet`, `via` \
(`subject`/`semantic`/`affects`, joined with `+` when several), optional `distance`, \
`same_entity`, `tag_overlap`, `anchor_score`. `same_entity` is true on exact `subject_id` \
equality, or (legacy `subject_id = null` rows only) when BOTH anchor_score >= 1 on key+title \
with a relative high-df cutoff (`df <= max(25, ceil(0.01*rows))`, stopword-filtered tokens) AND \
semantic support (arrived from per-fact KNN within distance), and only the top 1-2 by anchor \
score; everything else is false. Returns `{item, neighbours, counts}` where counts are \
`union_candidates`, `candidates` (shown), `same_entity_true`, `same_entity_false`, `tag_overlap`, \
`anchor_pass`, `would_create_while_candidate_existed`, plus `semantic_error` (null unless a \
fact's semantic leg could not run). Cross-subject candidates are LINK-ONLY: \
put `[[candidate]]` only in the row you WRITE; the candidate is untouched; never \
rewrite/merge/rebalance into a non-`same_entity` row. Expired rows are refused by id. Order: \
claim → group_pull → neighbours → write memory (`subject_filing` for centroid filing, or \
`memory_upsert`/`memory_fold`) → receipt. Store \
verb only: no model/key/prompt.";
pub(super) const SHORT_TERM_GROUP_PULL_DESCRIPTION: &str = "\
Pull ONE consolidation group: pick the oldest pending `kind = remember` seed past the hold \
(`short_term_hold_secs` config item, default 3600s since `created`; an item inside the hold is not a \
seed), then take the WHOLE pending bucket with the same subject (partition by `subject_id` when \
set, else normalised `subject_key`; different subjects never share a group), ordered seed-first \
then semantic seed-anchored order (`short_term_group_max_distance`, default 0.52; `via` = \
`same-subject`, distance when within threshold), capped by `short_term_group_bucket_cap` (default \
40). No lexical/FTS leg. Then mark the seed and every bucket item `status = grouped`, `group_id = \
stg-<seed id>-<UTC YYYYMMDDHHMMSS>`, `claimed_at = now`, `claimed_by = <proven pen>` in ONE \
IMMEDIATE transaction. Already claimed/grouped, expired and `kind = forget` rows are never pulled; \
the seed always joins alone if its bucket has no other pending row. Returns `{group_id, items, \
stale_claims, expired, semantic_error}` (counts are 0 after the pull's recovery/sweep); an empty \
group (no eligible seed) is not an error. Items in a group share a subject; the row unit is the \
subject (facts one per line), and a group produces at most ONE created memory row per run unless \
the facts genuinely belong to different entities. Order: `short_term_group_pull` → `subject_match` \
(vector + key subject search) → write memory via consolidator-only `subject_filing` with \
`group_id`/`facts` (or `memory_fold`) and `origin = \"short_term:<id>\"` → `short_term_receipt` per item. Store verb only: no model/key/prompt/schedule.";

pub(super) const SHORT_TERM_GROUP_PEEK_DESCRIPTION: &str = "\
READ-ONLY gate for the consolidator script: look for ONE due consolidation group exactly as \
`short_term_group_pull` would pick it (same grouping function: oldest pending `kind = remember` \
seed past the hold + its whole same-subject bucket; config `short_term_group_max_distance` \
wins over the session default for ordering) WITHOUT claiming, recovering, sweeping or changing any row. Returns `{group_id: null, items, stale_claims, \
expired, semantic_error}`: `items` is empty when no seed is due, while `stale_claims` counts \
grouped un-filed claims older than the claim hold and `expired` counts expired pending/grouped \
items — a pull would recover/sweep them. Used by a cheap every-minute gate to decide whether an \
LLM worker should be woken (items non-empty OR stale_claims>0 OR expired>0); the worker then \
calls `short_term_group_pull` to recover/sweep, claim and process the group(s).";

pub(super) const SHORT_TERM_GROUP_DESCRIPTION: &str = "\
Read one short-term consolidation group by `group_id`, oldest first (`id ASC`), \
with the full queue row fields. Read-only: no writes, no visits/audit. Use after \
`short_term_group_pull`, then write memory via `memory_upsert`/`memory_fold` with \
`origin = \"short_term:<id>\"` (or `subject_filing` when filing a group with centroid matching), \
then `short_term_receipt` per item.";

pub(super) const SHORT_TERM_RECEIPT_DESCRIPTION: &str = "\
Record what ONE claimed short-term item became: `outcome` is `create` | `rewrite` | `discard`. Write the \
memory row FIRST through the existing store path (`subject_filing`, `memory_upsert` or `memory_fold`), and set \
`origin = \"short_term:<id>\"` on a row created from the item (#390 §4); this verb never writes memory \
rows. `create`/`rewrite` require `filed_key` naming an existing memory row the caller can read (a \
receipt for a missing row is refused) and set `status = filed`, `filed_key`, `receipt`, `resolved_at`. \
`discard` requires `reason` and MOVES the item to `short_term_discard` (kept searchable by its words \
via FTS). A claimed item past its expiration is moved to `short_term_discard` with reason `expired`. \
Guard: only the proven pen holding the claim (`claimed_by`) or an ancestor may receipt; an \
unclaimed, already-filed, or stale claim (older than the hold) is refused with a named reason. A caller that is not the holder or an ancestor is refused. One item at a time. Keep the memory row small and well linked: \
prefer creating or rewriting a focused row (one claim/entity), reference related memories by key \
as `[[key]]` in the body, and split rather than grow a row that is becoming fat. The receipt is \
the place to say what happened to each neighbour / `affects` hint (rewrote / retired / linked / \
left alone) and why anything related was not linked. Filing writes made with \
consolidator-only `subject_filing` (`group_id`/`facts`) record a content-free consolidator audit \
detail with candidate subject keys+distances, chosen subject key and basis, and `subject_created`; \
prefer that path so subject centroids stay current. Order: claim/group_pull → neighbours → \
subject_match → subject_filing → receipt.";

pub(super) const SHORT_TERM_LIST_DESCRIPTION: &str = "\
List short-term queue rows, oldest first (`id ASC`), with id, subject_key, subject_id, facts, tags, \
information (derived searchable text), pen, kind, expiration, created, status, claimed_at, \
claimed_by, encoded_at and age_s. Filter \
`status` = `pending` (default) | `grouped` | `filed`, and `limit` (default 50, max 500). Expired rows \
are omitted; this read is READ-ONLY (no writes, no visits/audit) — claim runs the expired/stale sweep. \
Worker order: \
claim/group_pull → neighbours → write memory via `subject_filing` or \
`memory_upsert`/`memory_fold` with `origin = \"short_term:<id>\"` on a created row → receipt.";

pub(super) const SHORT_TERM_REPORT_DESCRIPTION: &str = "\
The weekly OUT-OF-BAND read of the short-term queue for the last `days` (default 7, max 365): a \
read-only report the brain's weekly schedule calls; the store exposes the data, the brain writes \
the report. Returns `window {days, since, until}`; `discard {count, by_reason, \
sample, total_relearned, relearned_rows}` where count/by_reason/total_relearned cover \
discard rows discarded in the window, sample has up to `sample_limit` (default 10, max 100) newest \
rows with id/about/facts/tags/information/pen/kind/reason/discarded_at/relearn_count/last_relearned_at/receipt, \
total_relearned counts relearning matches in the window (later `learn` calls matching a \
discarded item's content words; a hit increments and flags the discard row, never \
re-enqueues) and relearned_rows counts distinct discard rows matched in the window; `refusals \
{count, over_cap_count, accepted_count, rate, over_cap_rate, by_size_bucket, sample}` covers remember \
refusals in the window, with accepted_count counting short-term learn items created in the window \
(queue + discard), rate = count / (count + accepted_count) and over_cap_rate = over_cap_count / \
(count + accepted_count) (null when there were no attempts), fixed char buckets `0`, `1-50`, \
`51-100`, `101-150`, `151-200`, `201-250`, `251+`, and sample has up to `sample_limit` newest rows \
with id/about/facts/pen/size_chars/reason/at (refusals keep their text and a 30-day shelf life); `latency {filed_count, p50_seconds, \
p90_seconds}` for learn rows filed in the window (created to resolved_at, nearest-rank \
percentiles, null when none); `queue {pending, oldest_pending_age_s, grouped, discarded, \
groups_of_one}` is the current snapshot: live pending/grouped learn rows excluding \
expired, age of oldest pending, all-time discarded learn rows, and currently grouped \
groups holding exactly one item. `counters {rebalances, splits, merges, cross_subject_flags, \
subject_key_exact_hits, subject_key_learns, subject_key_exact_hit_rate, new_subjects, \
new_subjects_per_day}`: structural actions counted from record `detail.action` only \
(rebalance/split/merge in the window); cross_subject_flags = memory rows receiving filed facts \
from >1 distinct normalised subject_key in the window (a flag, not a failing invariant — the \
bin multi-subject row is legitimate); exact-hit rate = light share of remember queue rows in the \
window whose subject_key matched an existing subject at learn time; new subjects minted in the window and per day (every mint from an explicit subject_key, so \
after rollout this tracks new memory rows, not subjects learned). `same_entity` true/false counts are returned by `short_term_neighbours`, \
not persisted here. No writes, no visits/audit.";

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
        description = "Legacy limit parameter (default 40, max 50). Ignored for grouping: the group is the whole same-subject bucket capped by config `short_term_group_bucket_cap` (default 40)."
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
    #[schemars(
        description = "Legacy limit (ignored for candidate selection: the union is capped at 10 shown rows with reserved anchor-pass slots)."
    )]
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
Learn one or more facts about ONE subject: `subject_key` is required and is the subject's slug \
name — lowercase letters, digits and hyphens (e.g. `jane-doe`), not a headline or a sentence. \
A subject is the primary person, place, or thing that the memory is about. A subject normally \
has many memories. CALL `subject_search` (and `subject_match` / `subject_filing` when filing from facts) FIRST to see \
whether the person/place/thing already has a subject, and reuse the matching key rather than \
coining a near-duplicate (e.g. `james` vs \
`james-blackwell`, `stet-health` vs `james-health`); also reuse the `subject_key` from the \
memory_search/memory_get hit you just read when the subject already exists (any existing subject \
or memory key is accepted as-is). If it is new, pass a short slug like `jane-doe` — \
spaces/punctuation are refused for a new key (cap 100 chars). Do \
not bake state, dates, an aspect or two topics into the key; put those in `tags` or `facts`. \
`facts` is one or more atomic, self-contained claims (a list, or a newline-separated string), \
each up to 250 characters, one claim per item; learn enqueues ONE pending short-term row per \
fact (information = `subject_key` + newline + fact). Optional `tags` (max 8), optional `affects` \
(memory keys this learn may affect — a hint only: nothing is written to them at learn time and \
the consolidator decides at filing whether to rewrite, retire, link or leave alone), and \
optional UTC `expiration` (YYYY-MM-DD HH:MM:SS). learn names the subject and never mints a \
subject or a memory row (a memory row gains a subject only when a write names an explicit \
`subject_key`). Over the cap it refuses instead of \
truncating: split the long fact. Returns `{ids, status: \"pending\"}`.";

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
        description = "Required. The subject's key/slug — lowercase letters, digits and hyphens (e.g. jane-doe), not a phrase or headline. A subject is the primary person, place, or thing that the memory is about. A subject normally has many memories — call subject_search first and reuse the matching existing key rather than coining a near-duplicate. Reuse the subject_key from the memory_search/memory_get hit you just read; if new, a short slug (spaces/punctuation refused for new keys, cap 100 chars; existing subject/memory keys are always accepted). Keep state, dates, aspects and multiple topics out of it; they belong in tags or facts."
    )]
    pub subject_key: String,
    #[schemars(
        description = "One or more facts about `subject_key`: one fact per list item (a newline-separated string is also accepted), each up to 250 characters. One short-term row is enqueued per fact."
    )]
    #[serde(deserialize_with = "deserialize_facts")]
    pub facts: Vec<String>,
    #[schemars(description = "Optional UTC expiry for the short-term item (YYYY-MM-DD HH:MM:SS).")]
    pub expiration: Option<String>,
    #[schemars(
        description = "Optional tags for the subject/facts (max 8); the store normalises them."
    )]
    pub tags: Option<Vec<String>>,
    #[schemars(
        description = "Optional memory keys this learn may affect (contradict, stale or extend). A hint only: nothing is written to them at learn time; the consolidator gives them special attention at filing (max 16)."
    )]
    pub affects: Option<Vec<String>>,
}

pub(super) const FORGET_DESCRIPTION: &str = "\
Forget ONE memory: pass its memory key, or free text that resolves lexically to exactly one \
live memory. The target is resolved and the caller's delete authority (proven pen and \
protected lease) is checked at enqueue; a queued intent is not authority and is re-checked at \
execution. The forget item stores the target key and the expected title+body content hash. Zero \
matches are discarded immediately with reason `no such target`; multiple matches are refused \
naming the candidate keys. Returns `{id, status: \"pending\", target_key}` or a discarded outcome \
`{id, status: \"discarded\", reason: \"no such target\"}`.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgetParams {
    #[schemars(description = "A memory key, or free text naming one live memory.")]
    pub information: String,
}

pub(super) const SHORT_TERM_FORGET_DESCRIPTION: &str = "\
Execute ONE pending `kind = forget` short-term item by id. Re-checks the requesting pen's delete \
authority over the target (protected live lease), then the target's current \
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
pub struct DiffParams {
    #[schemars(description = "The memory key whose current text and record are compared.")]
    pub key: String,
    #[serde(default)]
    #[schemars(
        description = "How many recent versions to place beside current text (default 5, max 50)."
    )]
    pub n: Option<usize>,
}
