# BPMN processes

## BPMN processes

`tentaflow-core/src/processes/` (model, parser, runtime, repository, simulation), wire in
`tentaflow-protocol/src/processes.rs` (`ProcessPayload`, append-only, tags by variant name, new
fields `#[serde(default)]`), editor in `www/js/modules/flows-builder/`. Plans and per-package
status: `docs/BPMN_PROCESS_PLAN.md` §10, `docs/BPMN_B3_PLAN.md`.

- A service task never counts as done without an explicit activity result: a run whose result
  block did not execute is an error (`ACTIVITY_RESULT_NOT_PRODUCED`). Service invocations are
  durable (`bpmn_service_invocations`: prepared → may_have_executed/uncertain → observed →
  accepted), so a result observed after the activity closed is neither re-executed nor lost.
- **People of a user task** (`human_tasks/`, contract in `docs/BPMN_HUMAN_TASKS_PLAN.md`) live
  BESIDE the engine: a task with `work` settings keeps the initiator as `assignee_user_id`, the
  proofs see one merged result, and `bpmn_task_{work,people,log,notices}` say who may act and
  see. A trigger on `bpmn_user_tasks.status` closes them, so a migration that rebuilds that table
  must recreate it. A person of a task reads the case as `Assignee` with values REDACTED and may
  not send messages (`InstanceReader`); the values reach them only through the task's fields.
- A model without `work` / `fields` must keep its exact bytes (published versions are hashed):
  every new model field is skipped when empty.
- Process requests are assembled in `www/js/protocol/codec.js` through `processFrame`, not in
  `requests.js`.
- **Forms of applications** (`app_forms/`, contract in `docs/APP_FORMS_PLAN.md`). An addon declares a form
  (`[[process_form]]`), Core keeps its records, `ProcessModel.application` says who sees and changes which part.
  Who approves what lives only in the people of a task, never in the addon and never in the organization structure.
  Rights are computed on every read and every write from the case as it stands (`access.rs`), never from what the
  screen sent; a person with only a task reads through the task, not through the record.
  A step is behind (`ProcessCaseCondition::Step`) when its token was consumed AND nothing waits on it: a waiting step
  swaps the token it was reached with for one it waits on, so a used token alone proves nothing.
  A record's change and its outbox row are one transaction; the worker delivers the newest state, so an addon must
  store states, not differences. The browser codec lists the known keys of a process model (`codec.js`): a new
  model field that is missing there cannot be saved.
- **Simulation** runs on a PRIVATE in-memory database built from a per-process template, with a
  virtual clock and deterministic ids (`SimulationIdSource`); it writes no `audit_log` rows and
  never touches production state. Production functions used by it are split into `*_in_tx`
  parts that take an injected clock, id source and `SimulatedDelivery`; the production wrappers
  must stay behaviourally unchanged. Published versions of called processes are read from
  production ONCE at Start and pinned into the private DB. `ExecutionMode::RealExecution` is
  deliberately refused (`SIMULATION_REAL_EXECUTION_UNSUPPORTED`) - the production executors are
  bound to the production DB; do not add it without an owner request.
- The trial of the editor ("Wypróbuj", `process-simulation.js`) simulates the saved DRAFT
  (`version: null`), so an author tries a process before publishing it. "One step back" plays the
  commands again on a new run with the same `startMs`; a command must therefore find its task by step
  and order, never by the id of the first run.
- Publishing requires a `note` (what changed); it is the text of the version list.
- An arrow may lead back to an earlier step ("Do poprawy") and several arrows may enter one step. The
  person who gets the task again sees who sent it back and why (`before` of the task).
- Who does a task, up to what amount and by when is set ONLY in `UserTask.work`, never in the
  organization structure. The structure only answers who holds a position today.
- Lists that the editor iterates (`ProcessTaskWork.{instructions,sees,form,outcomes}`,
  `ProcessFieldSpec.options`) are always on the wire; `LinkCatch.sourceRefs` and every other
  list with `skip_serializing_if` arrives ABSENT when empty.
- Simulation limits have stable codes: scopes 32, repetition groups 32, occurrences 128,
  instances per call tree 8 (`SIMULATION_SCOPE_LIMIT`, `_REPETITION_LIMIT`, `_CALL_LIMIT`,
  `_CALL_PIN_UNAVAILABLE`, `_CALL_UNSUPPORTED`); `SIMULATION_HORIZON_REACHED` bounds Advance.
- TRAP: `dispatch/processes.rs::error()` routes by message substrings ("not found", "Query
  returned no rows"); a simulation refusal whose text contains them loses its code. Downcast
  simulation error types FIRST.
- TRAP: `timers.rs` inserts `timer_fired` at event index 0 and must shift every stored event
  index (`create_signals[].source_event_index`, activity IO index fields); a new stored index
  needs the shift and a test.
