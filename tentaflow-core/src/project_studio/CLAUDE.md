# Projekty

## Projekty

`tentaflow-core/src/project_studio/` (directory name only; the module is "Projekty") - native core module (NOT a WASM addon). Registry
(projects, members, creator grants, chats, notifications, `project_schedule_hints`) in
`<data>/projects.db`; per-project content in `<data>/projects/<id>/{project.db, files/<sha256>,
vectors/}` behind a bounded pool cache (`project_db.rs`: LRU max 16 open pools + idle sweeper,
migrations on every open, strict `validate_project_id` path guard, `checkpoint_all` at
shutdown). UI `www/js/modules/project-studio.js`, apps-home tile `projekty` WITHOUT
`requiresPowerUser`.

**Wire contract.** One `MessageBody::ProjectStudioBody(ProjectStudioPayload)` - strictly
append-only (ciborium tags by variant NAME: never rename or reorder; the current list is the enum
itself in `tentaflow-protocol/src/project_studio.rs`, golden test `project_studio_wire_golden`
beside it). There is **no** 256-variant cap - that claim, still repeated
in a few file headers, is wrong on both counts: the dependency is ciborium 0.2.2 (there is no
0.8), and `MessageBody` ships well over 256 variants. Tags are NAMES, proved by
`events::tests::message_body_is_tagged_by_variant_name`. So the binding rule is **never rename a
variant** - a rename silently breaks every deployed peer while round-trip tests stay green.
A new feature still belongs in a NEW sub-enum, for readability, not for capacity. Struct FIELDS
are append-only the same way - add with `#[serde(default)]` so peers that omit them still decode.

**Permissions.** Migration 119: `project_studio.read` (all roles) + `project_studio.admin`
(org_admin). Creating a project needs a per-user grant (`project_creator_grants`); in-project
roles owner/manager/editor/tester/viewer. Non-members get uniform NotFound (no existence leak);
an archived project is read-only (`require_active`). Chats are private per user - every chat
query is hard-filtered by `user_id`, with no admin bypass.

**Knowledge scope** (`services/knowledge/`). A run that reads or writes a knowledge base (project
chat turn, project ingest, a question an agent asks a source) carries ONE `KnowledgeScope` in
`ctx.knowledge`. Only Core mints it, at the entry point and after the access check:
`for_project` (read, as the user - a refused and a missing project fail alike) and
`for_project_ingest` (write, used only by the job runner, which re-checks access before every
file). Its fields are private and it has no `Deserialize`, so `envelope.meta`, a block config, a
tool argument or an addon can neither forge nor widen it; the model never picks the bound
source. The scope also carries the project's model hint (blocks opt in with
`knowledge_model: true`; there is no `meta["project_model"]` any more) and the TentaGraf search
switch. Knowledge tools are `core.knowledge_list` / `_sources` / `_search` /
`_file_summaries` / `_digest` and the flow tool `flow.knowledge_ask`; a tool may name another
source only by an opaque `KnowledgeHandle` (`project:<id>`), checked as the acting user like the
bound one. Source metadata (files, summaries) is read through `KnowledgeCatalog`, never from the
Projekty storage directly. Migration v218 renamed the old `core.project_*` tools, the
`project_knowledge` block (now `knowledge_search`, config `source`) and the flow tool target
(`knowledge`); `SCHEMA_VERSION` 33 keeps an un-migrated node out of the mesh, and the sync
materializer runs the same v218 rewrite (`knowledge_agent_params` / `knowledge_agent_prompt` /
flow rewrite) on every replicated flow, flow version and agent, because operations captured
before the upgrade still carry the old names. A new rename of a replicated name needs the same
materializer step.

**Several sources in one question.** `flow.knowledge_ask` with more than one source runs the
search flow ONCE with a `KnowledgeSet` (minted only from `KnowledgeScope::for_project` scopes) in
`ctx.knowledge_set`, never beside `ctx.knowledge`. `storage_scope` refuses a run with a set
bound, so a single-store block fails instead of reading one project as if it were all of them;
only `vector` search, `rag_accumulate` / `rag_finalize` and the knowledge tools read a set. Every
fragment of such a run carries `project_id` / `project` (dedup, file notes, footnote file names,
`label_hits` / `label_overview` are keyed by project too), the projects' lists are merged by rank
in turns (raw scores of two collections are not one scale), and access is rechecked for every
source after the run - one withdrawn source fails the whole answer.

**Knowledge.** Files the shared ingest flow can parse (prose, office, PDF, scans, images) go
through the project's INGEST flow (`rag_ingest_flow`) with a write scope - one implementation of
parsing, chunking, embedding and `store`, shared with the RAG addon. Only source code (chunked by
lines, line range as `location`) and URL sources stay on the native path (`ingest.rs`), which
writes their passages to TentaGraf itself (`project_studio/tentagraf.rs`: code as isolated
passages, pages with full extraction). Vectors live under scope `ps-<project_id>`
(`project_vector_scope`), namespace `passages` at `<project dir>/vectors`. Jobs: cancel registry +
`log_bus` progress + panic guard + semaphore of 2 concurrent ingests. The state of a source comes
from ALL its files (`repository::settle_source`), never from the last job: a job reads some of them.
While another job of the source is outstanding it stays `indexing`; files an ingest never reached make it
`cancelled`. The dashboard reads the phrases of `files_problem` word for word. Upload: the server takes
chunks up to 4 MiB and caps neither file size nor file count; the dashboard sends 512 KiB chunks
because a 1 MiB chunk plus its CBOR envelope exceeds the 1 MiB binary-WS frame limit.

**File summaries** (`summary.rs`, table `file_summaries`, migration 7). After a job every ready file
gets ONE summary (≤ 8192 tokens, alias `rag-llm`) written in the background. Nothing larger than
`MAP_INPUT_CHARS` (~16k tokens) goes to one model call, so a 32k-context model suffices: a long document
is cut into windows, each is summarised, the partials are folded level by level, and a document needing
more than 24 windows is covered by evenly spaced ones (`coverage_pct` says how much). A reply cut off by
its token cap is retried shorter, never stored. Agent tools `core.knowledge_file_summaries` (list /
random / by id) and `core.knowledge_digest` (folds many summaries into one text of a requested size);
a run that read a source as a whole sets `meta["rag_overview_done"]`. A summary belongs to one reading
of its file (`source_files.reading_id`), because the same bytes can be read into another text later. A
re-ingest checks it again, and when the text is the same (`text_sha256`) it stays without a model call.

**Chat and RAG flows.** A project chat turn runs the project's SEARCH flow by id
(`project_studio/rag_settings.rs`: settings `rag_search_flow` / `rag_ingest_flow` /
`project_model`, each falling back to the factory flow or to the flow's alias), with the envelope
from `search_envelope` and the scope minted by the handler. The two RAG flows
(`flows/rag/{ingest,agentic}.flow.json`, seeded by `seed_platform_rag_flows`; the search flow is
`core:rag-agentic`) are FACTORY flows, not system flows: editable, never overwritten once edited
(a row still equal to its `<id>-factory` version row follows a new binary's graph), restorable
through `factory_flow_json`. First `rag_followup` (agent `rag-dopytanie`, reasoning off) routes a
message whose session holds earlier answers: one call over the whole conversation (opening question
never dropped, newest turns whole) writes `meta.rag_followup`. `continue` skips the search through a
`condition` into `join`; the context is every passage the session's answers cited
(`citations_json`, newest first, deduplicated) plus those answers, their footnotes relabelled to the
new `[F#]`. `search` puts a self-contained `rag_search_query` in the payload (embeddings, BM25,
TentaGraf, reranker, `rag-badacz` read it) while `rag_original_question` stays what the answer refers
to. No session, no earlier answer, a `KnowledgeSet` run, no cited fragment
or an unreadable decision = plain search with the message, never a failed turn. Budgets of
`rag_followup`, `rag_finalize` and `conversation_history` come from the window of the model they
feed (`window_agent_id` + `window_share`; `context_tokens` replaces the window as given; a fixed
limit only caps) - never from an assumed 32k. The search is a loop region entered by
`rag_subqueries`: agent `rag-rozbicie` turns the question into at most 4 self-contained queries (the
original always first; one matter = one query; an unreadable answer or failed call = the question
alone), and each round runs `embeddings` → `vector` dense+BM25 [+TentaGraf] → `reranker` →
`rag_accumulate` for ONE query, so the reranker scores against that part, not the whole question
(a two-part question used to lose the weaker part's fragment at the cut). `rag_accumulate` gives
every query its own share of the passages, interleaved, and `rerank_top_score` is the WEAKEST
query's top score; with one query the flow behaves exactly like a single search. A `condition`
on `rerank_top_score` answers straight from those fragments when that score is sure enough,
otherwise agent `rag-badacz` (tool harness flow, `core.knowledge_*` tools, `on_error: continue`:
a failed researcher leaves the fragments already found, a cancelled run still fails) adds what is missing;
then `rag_finalize` → `conversation_history` → agent `rag-odpowiedz` → `output`. The answer gets
ONE user turn for the current question: file notes, earlier answers and fragments first, the
question LAST (Gemma's sliding window reads a question before 13k characters of fragments badly);
the chat stores the message before the run, so the history node's `turn_in_payload` drops that
stored copy, and the earlier turns stay a byte-stable prefix. The old
agent-less search flow (`core:rag-query`: planner, judge, answer check, repair round, graph
seed/facts blocks) was retired by v217: its row stays as an unpublished draft because
`flow_executions.flow_id` has no cascade; a user flow still using one of its blocks fails
validation by name. Passages reach the model as fenced DATA (prompt-injection guard); citations
persist in `conversation_messages.citations_json`, and the chat and a `flow.knowledge_ask` call
both end in `citations::finish_answer`. `flows.is_system` (migration 118): system flows are
non-editable/non-deletable via the protocol, and sync NEVER trusts the wire `is_system` flag
(coerced to 0) - the local seed is the source of truth.

**Footnotes** (`project_studio/citations.rs`). The context numbers every fragment in one list -
vector, BM25 and TentaGraf hits alike - under a
header whose only bracketed text is the label (`=== Fragment [F2] - plik: … ===`); a model
copies whatever else stands in brackets there as a "citation", and the label carries a letter
because a bare number is also what a numbered list in the text looks like (a model cited `[6]`
for list item 6 in a context of five fragments). The stored answer shows plain `[n]`. Before a chat answer is stored,
`settle` checks each bracketed reference (`[F2]`, `[F2, F5]`, or a bare number) against the
fragments the model was given: a number outside the list is removed, a reference by file name becomes its number, `[robot]`-style text
and markdown links are left alone. The stored `citations_json` holds only the cited fragments,
each with its number under `n`, and the `citations` stream chunk carries the corrected text.

**No figure gate on answers.** Nothing compares the figures of an answer with the fragments by
pattern: a sum, a difference, a count of days or an amount written with another thousands
separator stands in no fragment and is right. The removed check replaced correct answers of a 31B
model with a refusal. Getting figures right is the model's reasoning - prompts and fine-tuning -
not a regex in the harness.

**Flow runs on the Events log.** Every block reports start, end and input/output - members of a
loop round too, once per round (`execute_subdag`); the region's entry is the exception, its id
already spans the region. A model or embedding call a block makes by itself is a step of its own,
id `<block>/<what>#<n>` (`tentagraf_openie/<step>#<fragment>`, `tentagraf_build/embeddings#<n>`,
`<vector block>/tentagraf_filter`). A top-level ingest is
recorded because `execute_ingest` gives it `flow_depth` 0 (`begin_run` skips depth > 0). The
timeline pairs step rows by NODE ID, not by type, and a failed step keeps no duration.

**TentaGraf** (`services/tentagraf/`, blocks `tentagraf_openie` → `tentagraf_build`). The
knowledge graph of a source lives in `tg_*` tables INSIDE the source's own database
(`project.db` migration V8, `schema.rs`), never in a file of its own, so deleting a file and its
graph contribution is one transaction (`tg_documents.doc_id` → `source_files` ON DELETE CASCADE),
coverage is one JOIN and the archive snapshot carries the graph. There is no graph engine in the
build any more (Cozo, the `graph` feature, graph host functions and addon graph collections are
gone; v219/v220 dropped the old project graphs and collection files after commit). Invariants:
- A passage IS a stored fragment, under the same `ref_id` as its dense/BM25 vector, and its
  vector is the fragment's dense vector from `embed` - one embedding space, one id set. A graph
  naming a passage no search returns is a bug.
- Both blocks stand BEHIND `store`, not beside it: the executor aborts every branch at the first
  failing block, so a parallel graph branch could cut the vector write short. A failing
  `tentagraf_*` block therefore leaves the file stored and searchable (dense/BM25 intact): the
  file is ready, its graph is recorded failed (`mark_file_failed`, no partial graph), and the job
  ends `failed` with "TentaGraf failed for N of M file(s)". A graph error caused by an
  unavailable backend is retried like any outage.
- `FileIndexWrites` travels in the ingest scope and says what became of the stored fragments, also when
  the run fails or is cancelled: written whole = only the graph failed (`with_text_kept`), broken = the
  file failed.
- A build of missing, failed or all graphs (`JobMode::TentaGrafBuild`) works on the fragments and vectors
  the index holds (`ingest.rs::graph_from_index`). It never reads the original, registers no version,
  calls no OCR and writes no index; its scope (`KnowledgeScope::for_graph_build`, access `Graph`) refuses
  `store`. Documents run only the graph blocks of the project's ingest flow with their own settings
  (`CompiledFlow::graph_branch`), code and pages the native build. Every fragment must be recorded in the
  catalogue as a fragment of the file's present version (`knowledge::indexed_fragments`), and the calls run
  as the job's initiator with that version as their input. Anything unproven, changed or no longer allowed
  is refused with a message, NEVER answered by an ingest: the file stays searchable, its graph fails. The
  index does not name the model of its vectors, so one fragment is embedded again and compared
  (`confirm_vectors`). `Reading::check` runs before every extraction call; `build_stored` checks again
  under the write gate and once more behind the write.
- When `store` rewrote a file without a graph (switch off, graph failed, run cancelled), the
  file's old graph row is withdrawn (`withdraw_stale_graph`, also in `tentagraf_build` with the
  switch off), so the graph never claims to cover text the index no longer holds.
- OpenIE: one entity call, then one triple call conditioned on that list, per fragment (agents
  `tentagraf-encje`, `tentagraf-trojki`); answers are cached by (sha256 of the fragment text,
  extractor identity incl. `PARSER_VERSION`) BEFORE normalization, so a re-ingest of unchanged
  text calls no model. An unreadable answer gets one repair call and is never cached. A call
  that timed out or failed on its own (`FragmentCallFailed`, sorted by `fragment_call_error`)
  costs only its fragment, counted as unreadable without a repair call; an outage or a stopped
  run still fails the block.
- Writes: every mutation of a store runs under its process-wide `write_gate`, taken BEFORE any
  transaction; embeddings and the synonym KNN are computed under the gate but before
  `BEGIN IMMEDIATE`, so SQLite's write lock (shared with every other write to `project.db`) is
  held only for the inserts.
- The ingest switch is the project setting `graph_extraction` (`meta["tentagraf_enabled"]`,
  absent = ON); without a write scope (RAG addon ingest) both blocks are a free pass-through.
- An archive imported under another embedding model marks the graph `stale_embeddings` and
  starts a re-embed (`invalidate_foreign_vectors`); a stale graph is not searched.

**Word search** (`services/vector/lexical.rs`). The `store` block writes a sparse BM25 vector
beside every fragment's embedding and `vector` op `search` with `lexical: true` fuses both lists
by RRF (`doc_vectors::search_namespace`, which turns the fusion score into the distance every
reader of a hit list expects). The fusion runs in Rust (`fuse_weighted_rrf`, rank from 1,
`w / (60 + rank)`, ties by dense rank then `ref_id`), not inside zvec: zvec's RRF has no list
weights and cannot take a list from outside the store. Dense and words at 1/1 order exactly as
zvec RRF(60) did (`rust_fusion_orders_like_zvec_rrf`). zvec's C API takes a sparse query only in
a multi-query of 2+ sub-queries, so `Collection::sparse_search` runs the same sparse query twice
under RRF - identical lists keep the sparse order; do not "simplify" it to one sub-query.
Dense search alone did not put a tax-scale table among the first
50 of 388 fragments of two statutes. The backend keeps no corpus statistics, so IDF is taken
over the fragments of ONE document and baked into the stored weights; a question carries plain
term weights. A collection has the sparse field from its creation or never: `store` replaces a
namespace created without it only once it holds nothing, so an older project gains word search
when all of its sources are removed and added again, and until then is searched by meaning only.

**TentaGraf in search** (`services/tentagraf/retrieve.rs`, `csr.rs`, `ppr.rs`). The project
switch "Wyszukiwanie z TentaGrafem" (`rag_settings::TENTAGRAF_SEARCH_SETTING`, default ON, absent = on) is
read when Core mints the `KnowledgeScope` (`tentagraf_search()`); the `vector` block with
`tentagraf: true` (agentic flow's `retrieve`) then adds the graph's passage list at
`tentagraf_weight` (0.5). With the switch off not one `tg_*` row is read. Steps follow
HippoRAG2: facts min-max scored against the question, top 5 to agent `tentagraf-filtr` (`…009d`),
an empty filter = empty list, entity seeds `score / |P(x)|` averaged, top 5; passages hold a
FIXED share of the reset mass (`passage_mass_share` 0.5), not 0.05 each, so a big corpus does not
turn PPR into dense order; PPR damping 0.5 with dangling mass back to the reset. A kept fact maps
to a candidate by normalized words or a unique pair of ends - an invented fact never seeds. A
graph not `ready` (incomplete, failed file, stale vectors) or in another embedding space is
skipped with `meta["tentagraf_skipped"]`; a question vector without the `embeddings` block's model
stamp is skipped too - an equal dimension does not prove one embedding space. The graph is cached per (source, store_id,
graph_version), 4 sources / 256 MiB LRU. Graph-only passages get their vector-index fields
through `doc_vectors::fetch_fragments` (filtered search, the block's filter ANDed).

**Fragments and their place** (`services/document/outline.rs`, block `chunk` with `context`).
The outline is read from the text (title, chapter words, `Art. N` / `§ N`, numbered and lettered
items that open a sub-list; quoted wording is content, with recovery when the extraction lost a
closing quote). `outline::split` gives every provision - an article, or an item that opens
a sub-list - a fragment of its own (plain items and lettered sub-items stay with it, a heading that
only introduces its list goes with the first provision, a longer one is cut by sentences) and every
fragment starts with one `# A › B › C` line. A fragment is named and embedded for what it starts
with: two provisions sharing one hid the tax scale and the entry-into-force article from both the
search and the reranker. `lexical.rs` gives the terms of that line a weight floor, because the
per-document IDF takes a document's own title to zero. PDF text (`rasterize.rs`) drops running
headers/footers and lays glyph columns out as `| a | b | c |` rows; a flattened table was misread.
The reranker block's `keep_top` keeps the first K hits of the search order whatever the model
scores. The Qwen3 reranker bundle carries its own instruction: the model card's "web search"
one scored 34 of 50 same-topic fragments at 0.9 or above.

**Gemma prompt format** (`routing/chat_template.rs`) writes `<bos>` itself - the MLX tokenizer
does not add it to an already formatted prompt, and a 12B without it reads a fraction of the
input - and opens the answer with the empty reasoning channel when the model's own
`chat_template.jinja` does (`closed_thought`). The MLX bridge takes `repeat_penalty` from core
(service `default_repeat_penalty`, 1.0 = off; a fixed penalty cut JSON lists short), masks the
model's `suppress_tokens` and streams the RAW text, reasoning markers included: core
(`mlx_swift_bridge.rs`, markers from the model's `soc_token`/`eoc_token` or `<think>`) splits the
channel into `reasoning_content` beside the answer, on macOS and iOS alike, so a thinking model's
reasoning is returned as reasoning, never dropped nor mixed into content. mlx-swift
(PrismML fork) and mlx-swift-lm are pinned as a pair in FOUR places: `MLXBridge`, `KokoroBridge`,
`vendor/MisakiSwift` and the iOS Xcode project.

**Agent generation** (`generation.rs`) does NOT parse a "return JSON" answer - the agent writes
through a DURABLE SINK, builtin `core.project_case_save`. The target project/generation is not a
tool parameter but a server-minted binding in `envelope.meta["ps_generation"]`, injected via
`AgentRunManager::spawn` extra_meta, so the model can never redirect output elsewhere. Each case
is validated at save; a rejection is a `[TOOL_ERROR]` scoped to THAT case and the model repairs
it. Terminal watcher via `await_run` (30 min budget) + lazy reconciliation after restart.

**Manual testing.** Cases are versioned (`test_case_versions`, append-only) under optimistic
locking - ONE conditional `UPDATE … WHERE current_version = expected`, so a stale editor loses
instead of overwriting. A run SNAPSHOTS the case into `test_run_items`/`test_run_steps`, so a
later edit never rewrites history; a pool item is claimed by a single atomic
`UPDATE … RETURNING`.

**Automated testing.** Service `test-runner`
(`tentaflow-containers/tools/{_services,docker,python}/test-runner`, FastAPI, port 8093,
pytest/Playwright/Locust/httpx in killable subprocesses). The per-run host allowlist is enforced
INSIDE PYTHON - `executor/sandbox_net.py` wraps `socket.getaddrinfo` plus connect/sendto before
untrusted code is imported; the container itself runs `network_mode=bridge`. Core hardens it
with `SandboxLimits::test_runner` → bollard `HostConfig` (read-only rootfs, two tmpfs,
4 GiB / 2 CPU / 512 PID, `cap_drop: ALL`, `no-new-privileges`), applied only when
`engine.id == "test-runner"`. A PER-RUN sandbox is DEFERRED, hence: a unit case carrying
`build_profile_ref` becomes item 'blocked' (it would silently degrade to pytest in an empty tree
and report green), and a runner reporting `isolated: false` is refused unless an admin flips
`project_studio_allow_unisolated_runner`.

**Environments** (`environments.rs`) invert the `web_research` SSRF rule: a PUBLIC target is
auto-approved, a private/LAN/loopback one queues for an admin. The class is computed over EVERY
resolved address of EVERY allowlist host (one LAN entry makes the environment private; an
unresolvable name counts as private) and is RE-CHECKED at submit (`recheck_private`) - DNS may
move to 127.0.0.1 long after approval. The secret is SettingsCipher-encrypted, decrypted at
exactly one place (the submission body, never logged) and scrubbed from stored artifacts.
Sources: git clone via the system binary (a `repo_url` reaching a private address is a HARD
refusal - code sources have no approval queue), ZIP (`enclosed_name`, symlink refusal,
entry/byte budgets enforced while writing) and OpenAPI parsed by our own generic `paths` walk
(NOT `openapiv3`, which rejects a whole document over one non-conformant field).

**Schedules** ('once' RFC3339 / 'interval' / daily cron in an IANA zone via chrono-tz, DST
resolved explicitly) fire from a 30 s loop that never opens a project speculatively: the
registry `project_schedule_hints` (`next_run_at` per project, NULL = nothing pending) lets ONE
query pick due projects, otherwise every tick would thrash the 16-pool LRU. A due schedule is
claimed BEFORE firing by a conditional `UPDATE … WHERE next_run_at IS <stale value>`, and the
tick also runs `auto_runs::reconcile_running`. Gate outcomes are not interchangeable: 'blocked'
(missing/unapproved environment - an admin decision) and 'skipped' (previous run open, archived,
nothing executable, no runner) never advance the failure breaker; 5 consecutive 'error' outcomes
set `auto_disabled` (resume is manual only).

**Service reports** (`service/`, module `service`, wire `ProjectStudioPayload::Service`). Faults the
contractor repairs within the times of a contract; one report is one row of `service_reports` plus
its history (`service_report_entries`) and its warnings and overruns (`service_report_marks`).
- *Sides.* `Side::of`: the customer is whoever holds the built-in function `customer`, the
  contractor whoever may write tasks (also with the tasks module off) or administers the project.
  Nobody is a customer by being an administrator or the owner, and only the owner of the project
  changes times, working hours and days off. Every step is checked in `steps.rs`; `steps::allowed`
  is also what the screens show as buttons.
- *Clock* (`clock.rs`) counts working hours and working days on the calendar of
  `processes/calendar.rs`; a working day is one whole window of work. The times of the contract are
  `settings::contract_settings`. A report without a category shows the critical deadlines and warns,
  but never gets an overrun; the category starts the count again from the beginning.
- *Marks* are unique per report, round, target and kind, so a restart or two loops at once write
  nothing twice. `take` and `save_settings` settle the marks due before they change anything, so
  an overrun nobody noticed yet is not lost with the step that hides it. A workaround is late only
  when it was given late; none at all is not an overrun.
- *Watch* (`watch.rs`) uses the registry table `service_clock_hints` like the schedules use theirs.
  The row is only a hint: it says "now" from before a change of the project (`expect`) until the
  change is saved (`refresh`), and at every start each project with the module is looked at once, so
  a crash between the two databases cannot oversleep a deadline. A project without the module has no
  row and is not opened. `expect` is called before the project lock is taken, `refresh` under it:
  the order is always project database, then registry.
- *Copies.* An imported project does not watch its reports until its owner takes the watch over
  (`WatchTakeRequest`); the original already announced its overruns.
- *Migrations.* The two schema steps carry their numbers in `SERVICE_CLOCK_VERSION` (`db.rs`) and
  `SERVICE_REPORTS_VERSION` (`project_db.rs`) and nowhere else.
- *Screens* are `www/js/modules/project-service/` with `css/project-service.css`; `project-studio.js`
  only mounts them (`mountServiceReports`). `model.js` decides from the answers what is shown (groups,
  buttons, the way of a report), `words.js` says it, the other files only draw. Texts live under
  `service_reports`: every refusal code has its sentence in `refused` and stands in `REFUSALS`, every
  step has its texts in `step`, `history` and `notice`, and `words.test.js` compares them with the
  Rust sources. A step is never taken by one click: `steps.js` opens its window first. `serviceSide`
  in `project-studio-access.js` repeats `Side::of` only to show the tab; the list then says the side.
- *Overruns in the CSV* (`csv.js`) are exact and as begun hours or days (`startedUnits`), because the
  contract counts a penalty for each of them; `Clock::minutes_late` therefore includes the begun
  minute. Amounts of money are never counted nor shown.

**ML Studio link** (`ml_link.rs`): ONE-WAY project→ML permission mirror (5 project roles →
editor/viewer). It acts as the ML project OWNER and records what IT granted in a project setting
(`ml_link_granted:<link_id>`), so it never revokes someone else's membership. The Power-User
wire gate is not waived; the 10 READ handlers in `dispatch/ml_studio.rs` are
`#[policy(UserSession)]` because each carries its own membership check (every MUTATING ML
handler stays `PowerUser`).

**Export/import** (`archive.rs`): the db snapshot is `VACUUM INTO` after a TRUNCATE checkpoint
(a plain file copy would archive a file missing its own `-wal` commits); the snapshot blanks
both `secret_enc` columns, resets every environment to 'pending' and DISABLES every schedule.
The manifest carries per-file sha256, verified after extraction; import enforces
`enclosed_name`, refuses symlinks, whitelists entry prefixes and caps entries/bytes. Vectors are
moved verbatim ONLY when the `rag-embeddings` alias resolves to the SAME target model and the
metric/dim/field fingerprint matches - otherwise the import re-indexes from archived blobs.

**UI conventions** pinned by `mockups/projekty-20260723/`: one toolbar row (searchbox + selects,
primary action right-aligned via `.ps-toolbar-spacer`), a `.ps-table-footer` summary under every
list, two-line table cells (`tf-table__cell-title` + `tf-table__cell-sub` with a readable detail), and
KPI rows built from full `tf-stat-card`s in `.ps-kpi-grid`. Lists never show an id, not even a short
one: a linked item goes by its name, or by a neutral "unavailable" text when it has none to show.
