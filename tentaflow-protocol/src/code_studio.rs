// =============================================================================
// File: code_studio.rs
// Purpose: Binary CBOR protocol for Code Studio - the workspace registry
//          (create, list, get, members, creator grants), work sessions
//          (open, list, close) and everything a session needs afterwards:
//          filesystem, git broker, patch sets and review, timeline, operation
//          journal, approvals and grants, runs, exec and terminal, workspace
//          settings and the semantic index. Sessions are private per user: the
//          server filters every session query by the authenticated caller, so
//          the wire never carries another person's unfinished work.
// Example: MessageBody::CodeStudioBody(CodeStudioPayload::WorkspacesListRequest {})
// =============================================================================

use serde::{Deserialize, Serialize};

/// Workspace row for the list and detail views.
///
/// `secret_ref` is deliberately ABSENT from the wire: it is a handle into the
/// node-local vault and means nothing on another node. `has_secret` is what the
/// UI actually needs - whether credentials are stored at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub workspace_id: String,
    pub name: String,
    pub slug: String,
    /// Node that OWNS the workspace. Only that node can run it; the others
    /// show it and say so.
    pub node_id: String,
    pub node_name: String,
    /// True when this Core is the owner node.
    pub is_local: bool,
    /// 'container' | 'trusted_native'. The native mode promises NO isolation
    /// from the host, so the UI marks it permanently.
    pub exec_mode: String,
    /// 'namespace' | 'firewall' | 'unrestricted' - how network policy is
    /// REALLY enforced, not what was requested.
    pub egress_enforcement: String,
    /// 'empty' | 'git'.
    pub repo_kind: String,
    pub repo_url: Option<String>,
    /// 'none' | 'token' | 'ssh_key'.
    pub repo_auth_kind: Option<String>,
    pub has_secret: bool,
    pub default_branch: Option<String>,
    pub target_branch: Option<String>,
    pub autonomy_ceiling: String,
    pub egress_policy: String,
    pub index_enabled: bool,
    /// 'provisioning' | 'active' | 'error' | 'archived'.
    pub status: String,
    /// Reason, present only for `error`.
    pub status_detail: Option<String>,
    /// Role of the calling user in this workspace.
    pub my_role: String,
    pub member_count: u32,
    pub open_sessions: u32,
    pub disk_used_bytes: u64,
    pub quota_disk_bytes: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
    /// Session ceiling of the workspace. `WorkspaceSettingsUpdateRequest` takes
    /// it, so the settings form has to be able to READ it back - otherwise it
    /// posts a value it never saw and silently resets whatever an administrator
    /// configured elsewhere.
    #[serde(default)]
    pub quota_sessions: Option<i64>,
    /// Sessions of the CALLER sitting in `waiting_user`. Not derivable from
    /// `open_sessions`: "how many are running" and "how many are blocked on a
    /// question from me" are different facts, and the second is what the
    /// dashboard KPI and the workspace tile count.
    #[serde(default)]
    pub sessions_waiting: u32,
}

/// Workspace member with display data resolved server-side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMemberInfo {
    pub user_id: String,
    pub display_name: String,
    /// 'owner' | 'editor' | 'viewer'.
    pub role: String,
    pub added_by: String,
    pub added_at: String,
}

/// Member entry as sent by the creation wizard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMemberInput {
    pub user_id: String,
    pub role: String,
}

/// One provisioning step, so a failed workspace can show WHERE it stopped
/// instead of a bare error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvisionStepInfo {
    pub step: String,
    /// 'pending' | 'done' | 'failed' | 'compensated'.
    pub status: String,
    pub detail: Option<String>,
    pub updated_at: String,
}

/// A work session on a branch of a workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub workspace_id: String,
    pub title: String,
    pub branch: String,
    pub autonomy_mode: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
    /// Harness flow the session runs, and the version it was PINNED to when it
    /// opened (§16.6). Both travel so the UI can open the flow in the Flow
    /// Builder at the shape this session actually executes, not at the latest
    /// edit.
    #[serde(default)]
    pub flow_id: String,
    #[serde(default)]
    pub flow_version_id: String,
}

/// Why a node cannot run a `process_sandbox` workspace, as a closed set.
///
/// A reason sentence cannot be translated - "process isolation requires the
/// current user's GUI launchd domain" is not something a Polish picker can
/// render - so the CAUSE crosses the wire and each locale says it in its own
/// words. `gui_session_required` names the missing GUI session;
/// `user_namespaces_denied` is the one the node repairs itself
/// (`ProcessSandboxRepairRequest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSandboxCause {
    NoSandboxBinary,
    SupervisorNotInitialized,
    MissingCoalition,
    GuiSessionRequired,
    /// `bwrap` is installed but the kernel denies it user namespaces (Ubuntu's
    /// AppArmor restriction). Fixable with root on the node itself.
    UserNamespacesDenied,
}

/// Node that can host a workspace, for the wizard's node picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceNodeInfo {
    pub node_id: String,
    pub name: String,
    pub is_local: bool,
    /// Whether this node can run a container-isolated workspace.
    ///
    /// A tri-state, for the same reason the sandbox flag is one: this node's own
    /// row is measured here, a peer's row carries what THAT node advertised, and
    /// a peer that advertised nothing stays `None`. `false` and `None` both keep
    /// the mode unchoosable, but only `false` lets the picker say the node has no
    /// runtime - an unknown must not be reported as a missing one.
    #[serde(default)]
    pub supports_container: Option<bool>,
    #[serde(default)]
    pub supports_process_sandbox: Option<bool>,
    /// The probe's own sentence. It is a DIAGNOSTIC, never the picker's
    /// primary text: that one is chosen from `process_sandbox_cause` and
    /// rendered in the reader's language.
    #[serde(default)]
    pub process_sandbox_reason: Option<String>,
    /// How this node would enforce egress policy.
    pub egress_enforcement: String,
    /// The cause behind a refusal, on every row that has one - this node's own
    /// probe here, a peer's ADVERTISED value there.
    ///
    /// A peer's availability is the peer's to report: this node cannot probe
    /// another one's launchd domain, so it renders the cause that peer sent
    /// over the mesh (`NodeInfo`) instead of guessing one. A peer that
    /// advertises nothing leaves `supports_process_sandbox` `None` and this
    /// `None` with it - the picker then says the owner has to answer.
    #[serde(default)]
    pub process_sandbox_cause: Option<ProcessSandboxCause>,
}

/// One entry of a worktree directory listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntryInfo {
    /// Always relative to the worktree root - a host path would leak the
    /// owner node's layout to every member of the workspace.
    pub path: String,
    /// 'file' | 'dir'.
    pub kind: String,
    pub size: u64,
    /// A symlink is listed but never followed by the executor, so the UI has
    /// to be able to mark it.
    pub is_symlink: bool,
}

/// One grep match. `column` is a character offset, not a byte offset, so the
/// editor can place the caret without re-decoding UTF-8.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrepHitInfo {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

/// One `git status` row. Index and worktree state are separate letters, the
/// same split porcelain uses, because a file can be staged and modified again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitStatusEntry {
    pub path: String,
    pub index_status: String,
    pub worktree_status: String,
    /// Set for renames; the previous path as git resolved it.
    pub old_path: Option<String>,
}

/// One commit of the session branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitCommitInfo {
    pub oid: String,
    pub short_oid: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

/// Branch row. `is_session` marks the `cs/<user>/<session>` branch the caller's
/// session works on, so the UI never offers to delete the branch under itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitBranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_session: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

/// One diff hunk as produced by the broker. `content` is the unified-diff body
/// WITHOUT the header line, which travels separately in `header`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffHunkInfo {
    pub idx: u32,
    pub header: String,
    pub content: String,
}

/// Worktree of a session. The on-disk path is deliberately absent: it is a host
/// path and means nothing to the browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub worktree_id: String,
    pub session_id: String,
    /// 'work' | 'integration'.
    pub purpose: String,
    /// Set for 'integration': the merge operation this worktree belongs to.
    pub op_id: Option<String>,
    /// NULL for an integration worktree - it is detached on purpose, so a merge
    /// cannot move the target branch before review.
    pub branch: Option<String>,
    pub head_commit: String,
    pub base_commit: String,
    /// 'creating' | 'ready' | 'dirty' | 'clean' | 'held' | 'detaching' | 'removed'.
    pub state: String,
    pub created_at: String,
    /// Paths the merge stopped on, for an integration worktree left in `held`
    /// (§11.6 pkt 3). The merge answer names them once; this is where they are
    /// read back from, because a reload has no other way to learn them and a
    /// conflict outlives the connection that produced it.
    #[serde(default)]
    pub conflict_files: Vec<String>,
}

/// Patch set header - the unit a human accepts or rejects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchSetInfo {
    pub patch_set_id: String,
    pub session_id: String,
    pub run_id: Option<String>,
    /// 'work' | 'merge'.
    pub scope: String,
    pub base_commit: String,
    /// 'open' | 'in_review' | 'accepted' | 'partially_accepted' | 'rejected'
    /// | 'superseded' | 'conflicted'.
    pub status: String,
    pub file_count: u32,
    pub created_at: String,
    pub decided_by: Option<String>,
    pub decided_at: Option<String>,
    /// The merge operation a set of scope 'merge' belongs to; `None` for scope
    /// 'work'. Without it a reader can only guess which merge a set decides by
    /// taking the newest one, and two merges of one session are ordinary - a
    /// first attempt left `held` after a conflict and a second one started
    /// after the target moved.
    #[serde(default)]
    pub op_id: Option<String>,
}

/// One hunk of a patch file, addressable so a decision can be per hunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchHunkInfo {
    pub patch_hunk_id: String,
    pub idx: u32,
    /// The `@@ -a,b +c,d @@` line. Positioning metadata, and the ONLY place it
    /// travels: `content` starts at the first line of the body.
    pub header: String,
    /// The hunk body WITHOUT its `@@` line - every row is a real diff row
    /// (` `, `+`, `-`, `\`). Repeating the header here made the first body row
    /// a header a renderer had to recognise and drop, and dropping it wrongly
    /// shifted every line number in the hunk.
    pub content: String,
    /// 'pending' | 'accepted' | 'rejected'.
    pub status: String,
}

/// One file of a patch set. The three blob hashes are the CAS contract (§13.2):
/// `patch_base_blob_sha` is frozen at open, `current_blob_sha` moves with every
/// edit, `accepted_blob_sha` is what review settled on and what the commit is
/// built from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchFileInfo {
    pub patch_file_id: String,
    pub path: String,
    pub old_path: Option<String>,
    /// 'add' | 'modify' | 'delete' | 'rename'.
    pub change_kind: String,
    /// 'pending' | 'accepted' | 'partially_accepted' | 'rejected' | 'conflicted'.
    pub status: String,
    pub patch_base_blob_sha: Option<String>,
    pub current_blob_sha: Option<String>,
    pub accepted_blob_sha: Option<String>,
    pub mode: String,
    pub hunks: Vec<PatchHunkInfo>,
}

/// Reviewer's verdict on a single hunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchHunkDecision {
    pub patch_hunk_id: String,
    /// 'accept' | 'reject'.
    pub decision: String,
}

/// Reviewer's verdict on a single file. `request_revision` is a third outcome
/// next to accept/reject: the change is neither taken nor thrown away, the note
/// goes back to the agent as the trigger of a revision run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchFileDecision {
    pub patch_file_id: String,
    /// 'accept' | 'reject' | 'request_revision'.
    pub decision: String,
    pub note: Option<String>,
    /// Empty means the file-level decision applies to every hunk.
    #[serde(default)]
    pub hunks: Vec<PatchHunkDecision>,
}

/// One event of the session timeline. `payload_json` is the event body rendered
/// as JSON for the UI; the authoritative form stays CBOR in `session_events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineEventInfo {
    pub seq: u64,
    pub event_id: String,
    pub kind: String,
    pub run_id: Option<String>,
    pub agent_id: Option<String>,
    pub created_at: String,
    pub payload_json: String,
    pub security_relevant: bool,
}

/// One row of the operation journal. The mounting and network profile travels
/// with it because "what was allowed" is meaningless without "in which profile
/// it ran".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationInfo {
    pub op_id: String,
    pub run_id: Option<String>,
    /// 'tool_call' | 'terminal' | 'ui' | 'shim' | 'flow_block' | 'coordinator'.
    pub origin_kind: String,
    /// fs_write | fs_delete | fs_rename | exec | git_commit | …
    pub op_kind: String,
    pub capability: String,
    pub idempotent: bool,
    /// 'pending' | 'completed' | 'failed' | 'unknown'.
    pub status: String,
    pub error: Option<String>,
    /// 'ro' | 'cow' | 'rw'; absent for operations that never enter a sandbox.
    pub mount_access: Option<String>,
    /// 'none' | 'gateway'.
    pub network_access: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// A pending or decided permission question.
///
/// An operation the PEP suspends is answered ONE way across this family: a
/// `Conflict` error whose message is `approval_required:<approval_id>: <summary>`
/// - never a successful body carrying a status. A suspended call journals no
/// operation, so a response shaped around `op_id` would have to invent one, and
/// half the family (`fs_write`, `exec`, `review_decide`, the secret verbs) has
/// no status field to say it in at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalInfo {
    pub approval_id: String,
    pub session_id: String,
    pub run_id: Option<String>,
    pub capability: String,
    pub summary: String,
    pub detail: Option<String>,
    pub target_digest: String,
    /// 'pending' | 'decided' | 'expired' | 'abandoned'.
    pub status: String,
    /// 'allow_once' | 'allow_for_run' | 'allow_for_session' | 'always' | 'deny'.
    pub decision: Option<String>,
    /// True for `git_push`, `git_merge`, `git_merge_finalize` and
    /// `secret_manage` - the UI must say the question cannot be switched off,
    /// and `always` is refused server-side for them.
    pub mandatory_interactive: bool,
    pub requested_at: String,
    pub decided_at: Option<String>,
    pub decided_by: Option<String>,
    /// The patch set this question is about, for the review gate (§9.3 step 5a).
    /// Two concurrent sets are ordinary - a work set and a merge set can be open
    /// at once - so the approval has to name WHICH one it decides.
    #[serde(default)]
    pub patch_set_id: Option<String>,
    /// The account this question is about, present only for a
    /// `capability = "account_login"` row - the agent stopped because its
    /// account is missing (C01). Carried on the row for the same reason
    /// `patch_set_id` is: the console rebuilds the question from the poll alone,
    /// and a card that had to cross-reference the run list would render an
    /// amnesiac version of itself whenever the two lists were a poll apart.
    #[serde(default)]
    pub account: Option<AskAccountInfo>,
}

/// The account question of a paused run (C01), as the console needs it.
///
/// Read-only description of what was asked: which agent stopped, on which
/// application, under which binding, and whether an account of the user's own
/// already exists. It carries no credential and no permission - connecting is
/// the whole answer, and the run re-resolves the account afterwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskAccountInfo {
    /// `claude-code` | `codex` | `grok-build` | `muse-code`.
    pub engine_id: String,
    /// The provider's product name for that id (`provider_accounts::engine`).
    pub engine_name: String,
    /// `global` | `user` - the agent's binding, which is WHY it was refused.
    pub mode: String,
    /// The agent that could not start.
    pub agent_name: String,
    /// The user's own account for the engine that exists but cannot be used.
    /// Absent when they have no account for it at all - the difference between
    /// "connect one" and "sign in again".
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub account_name: Option<String>,
}

/// A standing permission: either a session grant or a workspace allowlist row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrantInfo {
    pub capability: String,
    pub pattern: String,
    /// 'session' | 'workspace'.
    pub scope: String,
    pub granted_by: String,
    pub created_at: String,
}

/// Workspace-level `always` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllowlistEntryInfo {
    pub entry_id: i64,
    pub capability: String,
    pub pattern: String,
    pub created_by: String,
    pub created_at: String,
}

/// One run of the session chain. `trigger` is why the run exists at all, which
/// is what makes a revision chain readable instead of a flat list.

/// One task of a session's plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub ordinal: u32,
    pub title: String,
    pub detail: String,
    /// `pending` | `in_progress` | `done` | `blocked`.
    pub status: String,
    /// Why it is blocked, or why it was reopened.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunInfo {
    pub run_id: String,
    pub ordinal: u32,
    /// 'root' | 'subagent' | 'cli' | 'revision'.
    pub kind: String,
    /// 'user' | 'agent_spawn' | 'cli_delegate' | 'review_rejected'
    /// | 'test_failed' | 'merge_conflict' | 'merge_verify_failed' | 'resume'.
    pub trigger: String,
    pub parent_run_id: Option<String>,
    pub agent_id: Option<String>,
    pub status: String,
    /// Why this run is in the state it is: a review note for a run a person
    /// triggered, and for a run that ended badly the failure reason the
    /// timeline recorded. `session_runs` has no column for either, so the
    /// server reads it back out of the `run_finished` event - without it a
    /// failed run reads as a bare 'failed' and the reason is only in the
    /// database.
    pub note: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// Token accounting of the run (§17.3). Measured where the tokens are spent
    /// - `AiGateway` for the harness, the adapter for a delegated CLI - which is
    /// what makes a ticket budget enforceable instead of self-reported.
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    /// Model the run actually addressed; absent while the run has not resolved
    /// one yet.
    #[serde(default)]
    pub model: Option<String>,
    /// What the PROVIDER said the turn cost, in USD. `None` whenever nobody
    /// stated a price - which is every run we meter ourselves, because the node
    /// has no price feed and a figure derived from tokens would read as measured
    /// while being a guess.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// The account this run's CLI actually ran on (§2.5, C02). Absent for an
    /// agent that runs an LLM: there is no provider account behind it, and a
    /// chip that named one would be a fabrication.
    #[serde(default)]
    pub account: Option<RunAccountInfo>,
    /// The agent's name as the Agenci screen shows it, resolved by the server
    /// from `agent_id`, so the console never has to print a uuid for a run.
    /// Absent for a run with no agent or one whose agent was deleted since.
    #[serde(default)]
    pub agent_name: Option<String>,
}

/// The account one run ran on, taken from the CLI instance the run started -
/// the durable record of WHICH account served it, not a re-resolution of the
/// agent's binding at read time.
///
/// The difference matters: `agents.runtime_json` says what should resolve NOW,
/// and an operator may rebind an agent after the run. A chip that followed the
/// binding would silently relabel finished work with an account it never used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAccountInfo {
    /// The provider's own product name (`provider_accounts::AGENT_ENGINES`).
    /// DATA, not prose: there is nothing here to translate.
    pub engine_name: String,
    /// `global` | `user` - the scope of the account that served the run. A
    /// `global` binding resolves only to a global account and a `user` binding
    /// only to that user's own, so this IS the binding that selected it.
    pub mode: String,
    /// The account that served the run.
    #[serde(default)]
    pub account_id: Option<String>,
    /// The account's own display name, for the chip. Absent with `account_id`.
    #[serde(default)]
    pub account_name: Option<String>,
}

/// One row of the server-side VT grid. `text` holds the row's characters and
/// `attrs` one packed attribute word per character (foreground, background and
/// style flags), so a row travels as two values instead of a cell per object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCellRow {
    pub row: u32,
    pub text: String,
    pub attrs: Vec<u32>,
}

/// Index state of one branch. A drift between `indexed_commit` and the branch
/// head is a soft degradation, not an error, so the UI needs both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexStateInfo {
    pub branch: String,
    pub indexed_commit: Option<String>,
    pub files: u32,
    pub chunks: u32,
    pub updated_at: Option<String>,
    pub last_error: Option<String>,
}

/// One semantic-search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeSearchHit {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub score: f32,
    pub snippet: String,
    pub lang: Option<String>,
    pub commit: Option<String>,
}

/// VT cursor as the server-side machine holds it (§7.9). It travels with every
/// delta, not only with a snapshot: the caret moves on each keystroke, and a
/// client that had to wait for a snapshot to see it would render a terminal
/// whose cursor lags behind the text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCursorInfo {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

/// An open shell of a session. Enough to rebuild the terminal dock after a
/// browser reload without opening a second shell for a terminal that is already
/// running on the owner node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub terminal_id: String,
    pub title: String,
    pub rows: u16,
    pub cols: u16,
    /// Profile the terminal REALLY got, not the one requested (§7.2).
    pub mount_access: String,
    pub network_access: String,
    /// 'running' | 'exited' | 'reaped'.
    pub status: String,
    pub started_at: String,
}

/// One step of the merge saga (§11.6). ONE list describes the whole process,
/// from the integration worktree to the reference the finalize moves, and both
/// merge answers report it: `GitMergeResponse` for steps that already have an
/// outcome and `pending` for the rest, `GitMergeFinalizeResponse` for the same
/// list once the publish half has run. The eight steps are, in order:
///
/// `integration_worktree`, `private_ref`, `merge`, `patch_set`, `tests`,
/// `review`, `approval`, `update_ref`.
///
/// Test and review outcomes are separate steps precisely because they cannot be
/// inferred from the patch set's status - a set is `in_review` both before a
/// verification ran and after one failed. `review` is the set being handed to a
/// human, `approval` the decision that came back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeStepInfo {
    pub step: String,
    /// 'pending' | 'running' | 'done' | 'failed' | 'skipped'.
    pub status: String,
    /// WHY the step is not `done`, as a stable reason CODE the client maps to
    /// its own language - never a server sentence, which no browser can
    /// translate. `None` on a step that reached `done`, because a finished step
    /// owes no reason. The codes are:
    ///
    /// - `merge_conflicted` - the merge stopped on conflicting paths; they are
    ///   in `GitMergeResponse::conflict_files`;
    /// - `no_result_to_pin` - nothing to write under the private ref, because
    ///   the merge produced no tree;
    /// - `conflict_resolved_in_revision_run` - no patch set yet: a conflicted
    ///   merge is reviewed after a revision run resolves it;
    /// - `tests_not_run_by_merge` - Code Studio's merge NEVER runs tests. §11.6
    ///   pkt 4 makes verification an ordinary agent call on the integration
    ///   worktree (`core.exec`, or a spawned `code-tester`), and nothing links
    ///   such a call back to a merge operation, so no test verdict exists here
    ///   to report;
    /// - `awaiting_review` - the patch set is open and no verdict was given;
    /// - `target_moved` - the target branch moved after the reviewed merge was
    ///   computed, so the whole attempt is void (§11.6 pkt 6);
    /// - `update_ref_failed` - the compare-and-swap on the target reference
    ///   failed for another reason.
    pub detail: Option<String>,
}

/// A user the caller may still add to a workspace. Deliberately NOT
/// `project_studio::UserRefWire`: both families are append-only on their own
/// schedule, and sharing one struct would let a field appended for Project
/// Studio change the Code Studio wire without anyone touching this file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceUserCandidate {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
}

/// A project this workspace is linked to (§20). The relation is N:M, the
/// project name is resolved server-side - the browser has no route into the
/// project registry from the Code Studio screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectLinkInfo {
    pub project_id: String,
    pub project_name: String,
    pub linked_by: String,
    pub created_at: String,
}

/// One entry of a repository listing handed to a linked project. Names only:
/// a path INSIDE the repository, its mode and the blob id. Content is not part
/// of it - a project reads what the repository contains, not what the files
/// say - and no host path can appear here at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoEntryInfo {
    pub path: String,
    pub mode: String,
    pub blob_oid: String,
}

/// Code Studio message family (request + response). ciborium encodes variants
/// external-tagged by variant NAME, so never rename variants or fields without
/// updating the frontend and the golden test (`code_studio_wire_golden`).
/// Variant order is the wire contract: append-only, never insert or reorder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CodeStudioPayload {
    // ---- Registry ----
    WorkspacesListRequest {
        #[serde(default)]
        include_archived: bool,
    },
    WorkspacesListResponse {
        workspaces: Vec<WorkspaceInfo>,
        /// Whether the caller holds the per-user grant needed to create one.
        can_create: bool,
        nodes: Vec<WorkspaceNodeInfo>,
    },
    WorkspaceCreateRequest {
        name: String,
        node_id: String,
        /// 'container' | 'trusted_native'.
        exec_mode: String,
        container_image: Option<String>,
        /// 'empty' | 'git'.
        repo_kind: String,
        repo_url: Option<String>,
        /// 'none' | 'token' | 'ssh_key'.
        repo_auth_kind: Option<String>,
        /// Credential material. Travels once, is stored encrypted in the
        /// node-local vault and is never sent back.
        secret_material: Option<String>,
        /// Pinned SSH host key line, shown to the user on first contact.
        ssh_host_fingerprint: Option<String>,
        default_branch: Option<String>,
        autonomy_ceiling: String,
        egress_policy: String,
        index_enabled: bool,
        members: Vec<WorkspaceMemberInput>,
    },
    WorkspaceCreateResponse {
        workspace_id: String,
        /// The workspace starts `provisioning`; the UI follows it with
        /// `WorkspaceGetRequest` rather than assuming success.
        status: String,
    },
    WorkspaceGetRequest {
        workspace_id: String,
    },
    WorkspaceGetResponse {
        workspace: WorkspaceInfo,
        members: Vec<WorkspaceMemberInfo>,
        provisioning: Vec<ProvisionStepInfo>,
    },
    /// Re-runs provisioning of a workspace left in `error`. Completed steps are
    /// skipped, so this is a resume rather than a rebuild.
    WorkspaceRetryRequest {
        workspace_id: String,
    },
    WorkspaceRetryResponse {
        workspace_id: String,
        status: String,
        status_detail: Option<String>,
    },
    WorkspaceArchiveRequest {
        workspace_id: String,
        archived: bool,
    },
    WorkspaceArchiveResponse {
        workspace_id: String,
        status: String,
    },

    // ---- Members and the create grant ----
    WorkspaceMemberSetRequest {
        workspace_id: String,
        user_id: String,
        role: String,
    },
    WorkspaceMemberRemoveRequest {
        workspace_id: String,
        user_id: String,
    },
    WorkspaceMembersResponse {
        workspace_id: String,
        members: Vec<WorkspaceMemberInfo>,
    },
    WorkspaceCreatorGrantSetRequest {
        user_id: String,
        granted: bool,
    },
    WorkspaceCreatorGrantResponse {
        user_id: String,
        granted: bool,
    },

    // ---- Sessions ----
    SessionsListRequest {
        workspace_id: String,
    },
    SessionsListResponse {
        workspace_id: String,
        sessions: Vec<SessionInfo>,
    },
    SessionOpenRequest {
        workspace_id: String,
        title: String,
        autonomy_mode: String,
    },
    SessionOpenResponse {
        session: SessionInfo,
    },
    SessionCloseRequest {
        workspace_id: String,
        session_id: String,
    },
    SessionCloseResponse {
        session_id: String,
        status: String,
    },

    // ---- Filesystem (§7.7, §10) ----
    // Every path is relative to the session worktree. The server resolves it
    // through the directory-handle guard (§8); a path that escapes the worktree
    // is refused, never clamped.
    FileTreeRequest {
        workspace_id: String,
        session_id: String,
        /// Empty means the worktree root.
        #[serde(default)]
        path: String,
        /// 1 = the directory itself, deeper values expand subdirectories.
        depth: u32,
    },
    FileTreeResponse {
        session_id: String,
        path: String,
        entries: Vec<FileEntryInfo>,
        /// The server caps the entry count; the UI must say so rather than
        /// pretend the directory ended.
        truncated: bool,
    },
    FileReadRequest {
        workspace_id: String,
        session_id: String,
        path: String,
        /// 1-based, inclusive. Both absent = whole file up to the server cap.
        #[serde(default)]
        start_line: Option<u32>,
        #[serde(default)]
        end_line: Option<u32>,
    },
    FileReadResponse {
        path: String,
        content: String,
        /// Hash of the FULL file, not of the returned slice - it is the CAS
        /// token a later write has to present.
        blob_sha: String,
        truncated: bool,
        language: Option<String>,
        total_lines: u32,
    },
    FileWriteRequest {
        workspace_id: String,
        session_id: String,
        path: String,
        content: String,
        /// Absent = the file must not exist yet; present = compare-and-swap.
        #[serde(default)]
        expected_blob_sha: Option<String>,
    },
    FileWriteResponse {
        path: String,
        blob_sha: String,
        op_id: String,
    },
    FileCreateRequest {
        workspace_id: String,
        session_id: String,
        path: String,
        #[serde(default)]
        content: String,
    },
    FileDeleteRequest {
        workspace_id: String,
        session_id: String,
        path: String,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        expected_blob_sha: Option<String>,
    },
    FileRenameRequest {
        workspace_id: String,
        session_id: String,
        from_path: String,
        to_path: String,
        #[serde(default)]
        expected_blob_sha: Option<String>,
    },
    FileMkdirRequest {
        workspace_id: String,
        session_id: String,
        path: String,
    },
    /// Shared answer of create/delete/rename/mkdir. `blob_sha` is absent for
    /// delete and mkdir, which produce no content.
    FileMutationResponse {
        path: String,
        blob_sha: Option<String>,
        op_id: String,
    },
    FileGrepRequest {
        workspace_id: String,
        session_id: String,
        query: String,
        /// Path filter, e.g. `src/**/*.rs`. Empty = whole worktree.
        #[serde(default)]
        glob: String,
        /// False makes `query` a literal, so a user searching for `a.b` does
        /// not silently get a regex.
        #[serde(default)]
        regex: bool,
        max_results: u32,
    },
    FileGrepResponse {
        hits: Vec<GrepHitInfo>,
        truncated: bool,
    },

    // ---- Git broker (§10, §11) ----
    GitStatusRequest {
        workspace_id: String,
        session_id: String,
    },
    GitStatusResponse {
        branch: String,
        ahead: u32,
        behind: u32,
        entries: Vec<GitStatusEntry>,
    },
    GitLogRequest {
        workspace_id: String,
        session_id: String,
        /// Empty = whole branch.
        #[serde(default)]
        path: String,
        limit: u32,
    },
    GitLogResponse {
        commits: Vec<GitCommitInfo>,
    },
    GitBranchesRequest {
        workspace_id: String,
        session_id: String,
    },
    GitBranchesResponse {
        branches: Vec<GitBranchInfo>,
    },
    GitDiffRequest {
        workspace_id: String,
        session_id: String,
        /// Empty = the whole worktree.
        #[serde(default)]
        path: String,
        #[serde(default)]
        staged: bool,
        /// Commit or branch to diff against; empty = the session base commit.
        #[serde(default)]
        base: String,
    },
    GitDiffResponse {
        path: String,
        diff_text: String,
        hunks: Vec<DiffHunkInfo>,
        truncated: bool,
    },
    GitCommitRequest {
        workspace_id: String,
        session_id: String,
        message: String,
        /// The accepted patch set the commit is built from. Absent opens the
        /// review gate (§9.3 step 5a) instead of committing the worktree.
        #[serde(default)]
        patch_set_id: Option<String>,
    },
    GitCommitResponse {
        op_id: String,
        /// 'committed' | 'review_required'.
        status: String,
        commit_oid: Option<String>,
        /// Set when the gate opened a review; this is the set to decide on.
        patch_set_id: Option<String>,
    },
    GitPushRequest {
        workspace_id: String,
        session_id: String,
        remote: String,
        /// PERMANENTLY UNSUPPORTED - only `false` is accepted; `true` is
        /// refused with `NotAvailable` and the message
        /// `set_upstream_unsupported: …`.
        ///
        /// An upstream is a branch pointing at a remote NAME, and the name is
        /// resolved out of the repository's own config at push time. The broker
        /// dials only the URL its policy check judged (§11.4) and never lets
        /// repository data pick the destination, so it can neither record such
        /// a name nor honour one. The field stays on the wire because the
        /// contract is append-only.
        #[serde(default)]
        set_upstream: bool,
    },
    GitPushResponse {
        op_id: String,
        /// 'pushed' | 'failed'. A push waiting on a human is NOT a status here:
        /// every Code Studio operation the PEP suspends answers with the one
        /// error described on `ApprovalInfo`.
        status: String,
        remote_branch: Option<String>,
        error: Option<String>,
    },
    GitSyncRequest {
        workspace_id: String,
        session_id: String,
        /// 'fetch' | 'pull'.
        mode: String,
    },
    GitSyncResponse {
        op_id: String,
        /// 'fetch' | 'pull' | 'failed' - the mode that ran, or the failure. A
        /// sync waiting on a human answers with the approval error instead.
        status: String,
        ahead: u32,
        behind: u32,
        error: Option<String>,
    },
    GitMergeRequest {
        workspace_id: String,
        session_id: String,
        source_branch: String,
        target_branch: String,
    },
    GitMergeResponse {
        op_id: String,
        /// 'clean' | 'conflict'. A conflict is a result, not an error: the
        /// integration worktree stays in `held` so a revision run can work on it.
        outcome: String,
        conflict_files: Vec<String>,
        /// Patch set of scope 'merge', produced on a clean merge.
        patch_set_id: Option<String>,
        integration_worktree: Option<WorktreeInfo>,
        /// Target-branch tip the merge was computed on; finalize refuses if the
        /// branch has moved since.
        expected_old: String,
        /// The eight steps of §11.6 with their real outcome, `pending` for the
        /// half a merge has not reached yet. Without them the UI can only guess
        /// the state of the tests and the review from the patch set's status,
        /// which is a different fact.
        #[serde(default)]
        steps: Vec<MergeStepInfo>,
    },
    GitMergeFinalizeRequest {
        workspace_id: String,
        session_id: String,
        op_id: String,
        patch_set_id: String,
    },
    GitMergeFinalizeResponse {
        op_id: String,
        /// 'merged' | 'stale_base' | 'failed'. A finalize the PEP suspends
        /// answers with the approval error, like every other gated operation.
        status: String,
        merge_commit_oid: Option<String>,
        error: Option<String>,
        /// The SAME eight steps `GitMergeResponse` reports, now with the publish
        /// half decided. One list describes one process, so a client renders the
        /// merge and its finalize from one source instead of stitching two.
        #[serde(default)]
        steps: Vec<MergeStepInfo>,
    },
    /// Drops a held integration worktree and its private ref. Explicit, because
    /// nothing else may remove state a revision run is supposed to resume from.
    GitMergeAbandonRequest {
        workspace_id: String,
        session_id: String,
        op_id: String,
    },
    WorktreesListRequest {
        workspace_id: String,
        session_id: String,
    },
    WorktreesListResponse {
        session_id: String,
        worktrees: Vec<WorktreeInfo>,
    },

    // ---- Patch sets and review (§13.2, §16.4) ----
    PatchSetsListRequest {
        workspace_id: String,
        session_id: String,
        /// Empty = every status.
        #[serde(default)]
        status: String,
    },
    PatchSetsListResponse {
        session_id: String,
        patch_sets: Vec<PatchSetInfo>,
    },
    PatchSetGetRequest {
        workspace_id: String,
        session_id: String,
        patch_set_id: String,
    },
    PatchSetGetResponse {
        patch_set: PatchSetInfo,
        files: Vec<PatchFileInfo>,
    },
    PatchDecideRequest {
        workspace_id: String,
        session_id: String,
        patch_set_id: String,
        files: Vec<PatchFileDecision>,
    },
    PatchDecideResponse {
        patch_set_id: String,
        status: String,
        /// Files whose accepted hunks did not compose cleanly onto the base
        /// blob - decided at file level, never guessed.
        conflicted_paths: Vec<String>,
    },
    PatchSetAbandonRequest {
        workspace_id: String,
        session_id: String,
        patch_set_id: String,
    },

    // ---- Timeline, operations, approvals (§13.1, §13.3, §9.1) ----
    SessionTimelineRequest {
        workspace_id: String,
        session_id: String,
        /// Cursor: events with `seq` strictly greater are returned.
        #[serde(default)]
        after_seq: u64,
        limit: u32,
    },
    SessionTimelineResponse {
        session_id: String,
        events: Vec<TimelineEventInfo>,
        /// Cursor to pass as the next `after_seq`.
        next_seq: u64,
        has_more: bool,
    },
    SessionOperationsRequest {
        workspace_id: String,
        session_id: String,
        /// Empty = every status; `unknown` is what needs a human.
        #[serde(default)]
        status: String,
        limit: u32,
    },
    SessionOperationsResponse {
        session_id: String,
        operations: Vec<OperationInfo>,
    },
    /// Closes an operation left `unknown` after a crash. There is no silent
    /// retry: a non-idempotent effect is settled by a person or not at all.
    OperationResolveRequest {
        workspace_id: String,
        session_id: String,
        op_id: String,
        /// 'completed' | 'failed'.
        resolution: String,
        #[serde(default)]
        note: String,
    },
    OperationResolveResponse {
        op_id: String,
        status: String,
    },
    ApprovalsListRequest {
        workspace_id: String,
        session_id: String,
        /// Empty = every status.
        #[serde(default)]
        status: String,
    },
    ApprovalsListResponse {
        session_id: String,
        approvals: Vec<ApprovalInfo>,
    },
    ApprovalDecideRequest {
        workspace_id: String,
        session_id: String,
        approval_id: String,
        /// 'allow_once' | 'allow_for_run' | 'allow_for_session' | 'always' | 'deny'.
        /// `always` on a mandatory-interactive capability is refused at write.
        decision: String,
    },
    ApprovalDecideResponse {
        approval_id: String,
        status: String,
        decision: String,
        /// True when the answer woke a call that was parked on this card.
        ///
        /// A card raised by a run and answered too late leaves the decision
        /// recorded and the run already gone, which looks identical to a
        /// successful resume from the console. The console needs to be able to
        /// tell the operator which of the two happened, so the answer carries
        /// it rather than leaving it to be inferred from a timeline that has
        /// not been re-read yet. `false` is also the ordinary case for a card
        /// the dashboard raised for its own request - nothing parks there.
        #[serde(default)]
        resumed: bool,
    },
    SessionGrantsListRequest {
        workspace_id: String,
        session_id: String,
    },
    SessionGrantsListResponse {
        session_id: String,
        grants: Vec<GrantInfo>,
    },
    SessionGrantRevokeRequest {
        workspace_id: String,
        session_id: String,
        capability: String,
        pattern: String,
    },
    WorkspaceAllowlistListRequest {
        workspace_id: String,
    },
    WorkspaceAllowlistListResponse {
        workspace_id: String,
        entries: Vec<AllowlistEntryInfo>,
    },
    WorkspaceAllowlistSetRequest {
        workspace_id: String,
        capability: String,
        pattern: String,
    },
    WorkspaceAllowlistRemoveRequest {
        workspace_id: String,
        capability: String,
        pattern: String,
    },

    // ---- Runs and agents (§15, §16.3) ----
    SessionRunsRequest {
        workspace_id: String,
        session_id: String,
    },
    SessionRunsResponse {
        session_id: String,
        runs: Vec<RunInfo>,
    },
    /// A user turn addressed to the session's root agent.
    SessionMessageSendRequest {
        workspace_id: String,
        session_id: String,
        message: String,
    },
    SessionMessageSendResponse {
        session_id: String,
        run_id: String,
        status: String,
    },
    SessionCancelRequest {
        workspace_id: String,
        session_id: String,
        /// Absent cancels the whole session, including subagent runs.
        #[serde(default)]
        run_id: Option<String>,
    },
    SessionCancelResponse {
        session_id: String,
        cancelled_runs: Vec<String>,
        status: String,
    },
    /// Autonomy can be lowered freely and raised only up to the workspace
    /// ceiling (§25.1); the server clamps, the UI does not.
    SessionAutonomySetRequest {
        workspace_id: String,
        session_id: String,
        autonomy_mode: String,
    },
    SessionAutonomySetResponse {
        session_id: String,
        autonomy_mode: String,
        autonomy_ceiling: String,
    },

    // ---- Exec and terminal (§7.4, §7.8, §7.9) ----
    ExecStartRequest {
        workspace_id: String,
        session_id: String,
        /// Always a vector; a shell is one explicit, quoted argument.
        argv: Vec<String>,
        /// Relative to the worktree; empty = its root.
        #[serde(default)]
        cwd: String,
        timeout_secs: u32,
        /// 'ro' | 'cow' | 'rw'.
        mount_access: String,
        /// 'none' | 'gateway'.
        network_access: String,
        /// Drops the COW layer once the command ends.
        #[serde(default)]
        ephemeral: bool,
    },
    ExecStartResponse {
        exec_id: String,
        op_id: String,
        /// Echoed back RESOLVED: the PEP may hand out a narrower profile than
        /// the one asked for, and the user has to see which one ran.
        mount_access: String,
        network_access: String,
        ephemeral: bool,
        /// The mount the caller ASKED for, verbatim. `mount_access` is what the
        /// PEP resolved; when the two differ the request was narrowed, and a
        /// caller comparing one field against the other never has to guess
        /// whether the profile it got is the profile it wanted.
        #[serde(default)]
        requested_mount_access: String,
        /// True when the command runs against a COPY of the worktree: it may
        /// write, it may exit 0, and nothing it wrote reaches the worktree.
        /// `exec` is pinned to `cow`, so a caller asking for `rw` gets this
        /// flag instead of a silent no-op that reads as success.
        #[serde(default)]
        writes_discarded: bool,
    },
    ExecCancelRequest {
        workspace_id: String,
        session_id: String,
        exec_id: String,
    },
    ExecCancelResponse {
        exec_id: String,
        status: String,
    },
    TerminalOpenRequest {
        workspace_id: String,
        session_id: String,
        rows: u16,
        cols: u16,
    },
    TerminalOpenResponse {
        terminal_id: String,
        rows: u16,
        cols: u16,
        mount_access: String,
        network_access: String,
    },
    TerminalInputRequest {
        workspace_id: String,
        session_id: String,
        terminal_id: String,
        /// Key bytes as typed, already UTF-8 encoded by the browser.
        data: String,
    },
    TerminalResizeRequest {
        workspace_id: String,
        session_id: String,
        terminal_id: String,
        rows: u16,
        cols: u16,
    },
    TerminalCloseRequest {
        workspace_id: String,
        session_id: String,
        terminal_id: String,
    },
    /// Full grid, used on open and after a reconnect; the live stream carries
    /// only the changed rows.
    TerminalSnapshotRequest {
        workspace_id: String,
        session_id: String,
        terminal_id: String,
    },
    TerminalSnapshotResponse {
        terminal_id: String,
        /// Monotonic VT revision - the client discards a snapshot older than
        /// the deltas it already applied.
        revision: u64,
        rows: u16,
        cols: u16,
        cursor_row: u16,
        cursor_col: u16,
        cursor_visible: bool,
        cells: Vec<TerminalCellRow>,
    },

    // ---- Workspace settings, secrets, deletion (§19, §9.5) ----
    /// `exec_mode` is absent on purpose: the execution mode of an existing
    /// workspace is immutable (§9.5), so there is nowhere to send a change.
    WorkspaceSettingsUpdateRequest {
        workspace_id: String,
        name: String,
        autonomy_ceiling: String,
        egress_policy: String,
        #[serde(default)]
        target_branch: Option<String>,
        index_enabled: bool,
        #[serde(default)]
        quota_disk_bytes: Option<i64>,
        #[serde(default)]
        quota_sessions: Option<i64>,
    },
    WorkspaceSettingsUpdateResponse {
        workspace: WorkspaceInfo,
    },
    /// Credential material travels one way only. The response says whether a
    /// secret is stored and shows its fingerprint, never the material.
    WorkspaceSecretSetRequest {
        workspace_id: String,
        /// 'none' | 'token' | 'ssh_key'; 'none' clears the stored credential.
        repo_auth_kind: String,
        #[serde(default)]
        secret_material: Option<String>,
        #[serde(default)]
        ssh_host_fingerprint: Option<String>,
    },
    WorkspaceSecretSetResponse {
        workspace_id: String,
        has_secret: bool,
        /// Fingerprint of the stored key, i.e. a digest - not the key.
        fingerprint: Option<String>,
    },
    WorkspaceDeleteRequest {
        workspace_id: String,
    },
    WorkspaceDeleteResponse {
        workspace_id: String,
        status: String,
    },

    // ---- Semantic index (§14) ----
    IndexStatusRequest {
        workspace_id: String,
    },
    IndexStatusResponse {
        workspace_id: String,
        index_enabled: bool,
        branches: Vec<IndexStateInfo>,
    },
    IndexRebuildRequest {
        workspace_id: String,
        branch: String,
    },
    IndexRebuildResponse {
        workspace_id: String,
        branch: String,
        job_id: String,
        status: String,
    },
    CodeSearchRequest {
        workspace_id: String,
        session_id: String,
        query: String,
        /// Path prefix filter; empty = whole worktree.
        #[serde(default)]
        path_prefix: String,
        limit: u32,
        /// 'semantic' | 'grep'. The server may answer a semantic request with
        /// grep and set `degraded` - grep stays authoritative (§14).
        mode: String,
    },
    CodeSearchResponse {
        hits: Vec<CodeSearchHit>,
        /// The mode that actually ran.
        mode: String,
        degraded: bool,
    },

    // ---- Streams (§12.2, §13.3, §7.9) ----
    // Three subscriptions, each resumed from a cursor the CLIENT holds, so a
    // reconnect neither repeats nor skips: `after_seq` for the event log,
    // `after_revision` for the VT grid. A stream never carries raw VT bytes and
    // never carries an event body over the frame budget - that body is already
    // in the artifact store (§13.2) and the frame says so.
    //
    // Every stream closes with a NAMED reason, never a silent drop:
    //   `session_closed`       - the session was closed or interrupted
    //   `not_found`            - uniform denial; a non-member cannot tell a
    //                            missing workspace from someone else's
    //   `permission_revoked`   - membership, read permission or session
    //                            ownership was withdrawn mid-stream
    //   `workspace_not_local`  - the owner node is another one; mesh transport
    //                            for a remote workspace is phase 4
    //   `terminal_not_open`    - no such terminal on this node (a restart reaps
    //                            every shell, so the client must reopen)
    //   `terminal_exited`      - the shell ended; the grid stops here
    //   `index_unavailable`    - the semantic index does not exist on this node
    //   `internal_error`       - the server could not read its own state
    SessionStreamRequest {
        workspace_id: String,
        session_id: String,
        /// Resume cursor: events with `seq` strictly greater are sent. 0 replays
        /// the session from its first event.
        #[serde(default)]
        after_seq: u64,
    },
    /// One event of the session timeline, live. Same shape as
    /// `TimelineEventInfo` minus `event_id`: the stream is addressed by `seq`,
    /// which is what dedupes it.
    SessionStreamEvent {
        seq: u64,
        kind: String,
        run_id: Option<String>,
        agent_id: Option<String>,
        created_at: String,
        payload_json: String,
        security_relevant: bool,
    },
    SessionStreamEnd {
        reason: String,
    },
    TerminalStreamRequest {
        workspace_id: String,
        session_id: String,
        terminal_id: String,
        /// VT revision the client already holds. 0 - or any value that does not
        /// match the live grid - earns a full snapshot before the deltas.
        #[serde(default)]
        after_revision: u64,
    },
    /// Full grid: first frame of a stream whose client holds nothing usable,
    /// and again whenever the revision the client claims cannot be continued.
    TerminalStreamSnapshot {
        revision: u64,
        grid_rows: u16,
        grid_cols: u16,
        cursor: TerminalCursorInfo,
        rows: Vec<TerminalCellRow>,
    },
    /// Only the rows that changed. A resize rewrites every row, so the frame
    /// carries the grid size as well and a client never renders a stale width.
    TerminalStreamDelta {
        revision: u64,
        grid_rows: u16,
        grid_cols: u16,
        cursor: TerminalCursorInfo,
        rows: Vec<TerminalCellRow>,
    },
    TerminalStreamEnd {
        reason: String,
    },
    /// Indexing progress (§14). The index is phase 7: this stream exists so the
    /// UI has one place to attach, and until then it closes with
    /// `index_unavailable` rather than reporting progress that nothing produces.
    IndexStreamRequest {
        workspace_id: String,
        #[serde(default)]
        after_seq: u64,
    },
    IndexStreamEnd {
        reason: String,
    },

    // ---- Blob read and terminal inventory ----
    /// Reads one blob of the CAS by its digest (§13.2). Reconstructing a file
    /// after a partial acceptance needs the whole accepted blob, not the hunk
    /// windows the patch set carries.
    PatchBlobGetRequest {
        workspace_id: String,
        session_id: String,
        blob_sha: String,
    },
    PatchBlobGetResponse {
        blob_sha: String,
        content: String,
        /// The server caps the returned size; a truncated blob must be shown as
        /// truncated, never as the file.
        truncated: bool,
    },
    TerminalsListRequest {
        workspace_id: String,
        session_id: String,
    },
    TerminalsListResponse {
        terminals: Vec<TerminalInfo>,
    },

    // ---- Member candidates (§19) ----
    /// Users the caller may still add. `workspace_id: None` is the creation
    /// wizard, which has no workspace to exclude members of yet; `Some` is the
    /// member tab of an existing workspace and the answer leaves its current
    /// members out.
    WorkspaceMemberCandidatesRequest {
        #[serde(default)]
        workspace_id: Option<String>,
        query: String,
        limit: u32,
    },
    WorkspaceMemberCandidatesResponse {
        candidates: Vec<WorkspaceUserCandidate>,
    },

    /// One frame of `IndexStreamRequest` (§14), mirroring the indexer's own
    /// progress record field for field. `terminal` marks the last frame of THAT
    /// JOB - the stream stays open for the next one, so a client must not treat
    /// it as the end of the subscription; `IndexStreamEnd` is what ends it.
    IndexStreamProgress {
        /// Per-workspace progress cursor, the resume value of `after_seq`.
        seq: u64,
        job_id: String,
        workspace_id: String,
        branch: String,
        /// 'queued' | 'walk' | 'index' | 'done' | 'partial' | 'failed'
        /// | 'cancelled'. `partial` is a job that ran out of its time budget,
        /// which is a real outcome and not a failure.
        phase: String,
        files_done: u32,
        files_total: u32,
        chunks: u32,
        message: String,
        terminal: bool,
    },

    // ---- Project links and repository listing (§20) ----
    ProjectLinkListRequest {
        workspace_id: String,
    },
    ProjectLinkListResponse {
        workspace_id: String,
        links: Vec<ProjectLinkInfo>,
    },
    /// Links or unlinks one project. One variant for both directions, and the
    /// answer is `ProjectLinkListResponse` - the same shape the member tab
    /// uses, so the caller never has to merge a delta into a list it already
    /// holds.
    ProjectLinkSetRequest {
        workspace_id: String,
        project_id: String,
        /// True links, false unlinks.
        linked: bool,
    },
    /// Structure of a PINNED commit of a linked workspace. Addressed by a
    /// commit id and never by a path on the owner node: repeatability is the
    /// whole point of §20, and the host layout is not the project's business.
    RepoTreeRequest {
        workspace_id: String,
        /// The project asking. Visibility comes from the link, so a workspace
        /// nobody linked answers exactly like one that does not exist.
        project_id: String,
        commit: String,
        /// Path prefix INSIDE the repository; empty = the whole tree.
        #[serde(default)]
        path_prefix: String,
        limit: u32,
    },
    RepoTreeResponse {
        workspace_id: String,
        commit: String,
        entries: Vec<RepoEntryInfo>,
        /// The server caps the entry count; a cut listing has to say so rather
        /// than look like a small repository.
        truncated: bool,
    },

    // ---- Command output (§7.8) ----
    /// Reads back what a command printed. `ExecStartResponse` only says the
    /// command STARTED - the transcript lands in an artifact when it ends, and
    /// without this the only way to the stdout of a finished command was the
    /// artifact digest in a timeline row, which no client can dereference.
    ExecOutputRequest {
        workspace_id: String,
        session_id: String,
        /// The `exec_id` of `ExecStartResponse`, which is the operation id.
        exec_id: String,
        /// Cursor: lines with a lower index are skipped, so a poller can ask
        /// for the tail it has not seen.
        #[serde(default)]
        after_seq: u64,
        limit: u32,
    },
    ExecOutputResponse {
        exec_id: String,
        /// 'pending' | 'completed' | 'failed' | 'unknown' - the operation's
        /// status, because an empty tail means something different while the
        /// command is still running.
        status: String,
        /// Redacted transcript lines: the command line, then stdout, then
        /// stderr, exactly as the artifact stores them.
        lines: Vec<String>,
        /// Cursor to pass as the next `after_seq`.
        next_seq: u64,
        has_more: bool,
    },


    /// The session's PLAN - the task rows `core.task_plan` wrote and
    /// `core.task_update` moves. Read-only: the plan belongs to the agents that
    /// work it, and an operator watching should see the same list the build
    /// loop's gate is checking.
    SessionTasksRequest {
        workspace_id: String,
        session_id: String,
    },
    SessionTasksResponse {
        session_id: String,
        /// Tasks in the planner's own order.
        tasks: Vec<TaskInfo>,
        /// How many are not `done`. The number the gate acts on, sent so the UI
        /// never has to re-derive it and disagree.
        open: u32,
    },

    // ---- Process sandbox repair ----
    /// Makes the process sandbox of the node that EXECUTES this request work,
    /// where its cause is one root can fix there (`user_namespaces_denied`).
    /// Addressed to a peer through the envelope's forward routing, so a remote
    /// node is repaired by its own root, never by the dashboard's. Admin only.
    ProcessSandboxRepairRequest {
        /// The executing node's sudo password, used once for this repair and
        /// dropped. Required: the repair runs outside TentaNas, so there is no
        /// configured privilege channel to fall back on.
        sudo_password: crate::tentanas::SudoSecret,
    },
    /// The sandbox as measured AFTER the repair, so the caller shows what is
    /// true now rather than what the repair intended.
    ProcessSandboxRepairResponse {
        supports_process_sandbox: bool,
        process_sandbox_cause: Option<ProcessSandboxCause>,
        process_sandbox_reason: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message_body::MessageBody;
    use crate::wire_pin::{self, hex_bytes, name_digest};

    /// This very file, read at compile time. The byte goldens below pin a
    /// handful of SHAPES; the name goldens that follow pin the whole SURFACE,
    /// and they can only do that by reading the declarations. Field TYPES and
    /// serde attributes travel into the digest too (`crate::wire_pin`), so a
    /// `#[serde(rename)]` cannot move a name on the wire without failing here.
    /// What the digest reaches, and what it does not, is enumerated in
    /// `wire_pin` - this module's pin covers this file's own top-level
    /// declarations and nothing else.
    const SOURCE: &str = include_str!("code_studio.rs");

    /// Every `pub enum` of the module, read as a whole set rather than by name,
    /// so a domain enum added later cannot reach the wire unpinned. Each entry
    /// is the enum's own serde attributes followed by every variant with ITS
    /// attributes and fields, so `#[serde(rename_all)]` above the enum, a
    /// renamed variant, a reordered field inside one and an inserted variant
    /// all fail here - none of which a round-trip test can see, because it
    /// re-encodes with the new declaration.
    ///
    /// The byte goldens cover 16 of 135 variants - and of the server's own
    /// frames only two stream pushes, no `*Response` at all - which is why the
    /// declaration digest carries the rest.
    #[test]
    fn code_studio_variant_names_are_pinned() {
        let enums = wire_pin::wire_enums(SOURCE);
        let names: Vec<String> = enums.iter().map(|item| item.name.clone()).collect();
        assert_eq!(
            names.len(),
            2,
            "wire enum COUNT changed. Live enums:\n{}",
            names.join("\n")
        );
        assert_eq!(
            name_digest(&names),
            0xf41f_8e1a_8d5e_0eb9,
            "wire enum NAMES or their DECLARATION ORDER changed. The dashboard keys a cause by \
             its name, so a rename is a wire break even though a round trip stays green. Live \
             enums:\n{}",
            names.join("\n")
        );

        // (enum, variant count, digest of the variants in declaration order)
        let pinned: &[(&str, usize, u64)] = &[
            ("ProcessSandboxCause", 5, 0x4173_ad6e_75ed_9b50),
            ("CodeStudioPayload", 137, 0x72ef_04cb_779f_3232),
        ];
        assert_eq!(pinned.len(), enums.len());
        for (name, count, digest) in pinned {
            let item = enums
                .iter()
                .find(|item| &item.name == name)
                .unwrap_or_else(|| panic!("enum '{name}' is gone from the wire module"));
            let entries = item.entries();
            assert_eq!(
                item.members.len(),
                *count,
                "'{name}' variant COUNT changed. Appending is fine - update the count and the \
                 digest here in the same commit. Live entries:\n{}",
                entries.join("\n")
            );
            assert_eq!(
                name_digest(&entries),
                *digest,
                "'{name}' variant NAMES, their FIELDS, their ORDER or a serde attribute changed. \
                 ciborium tags variants by name, so a rename silently breaks every deployed \
                 browser while the round-trip tests stay green. Rename back, or update this \
                 digest deliberately. Live entries:\n{}",
                entries.join("\n")
            );
        }
    }

    /// The response STRUCTS, pinned the same way - the half the byte goldens
    /// never touched. `WorkspaceInfo` alone carries 28 fields the dashboard
    /// reads by name.
    #[test]
    fn code_studio_response_field_names_are_pinned() {
        let structs = wire_pin::wire_structs(SOURCE);
        let names: Vec<String> = structs.iter().map(|item| item.name.clone()).collect();
        assert_eq!(
            names.len(),
            36,
            "wire struct COUNT changed. Live structs:\n{}",
            names.join("\n")
        );
        assert_eq!(
            name_digest(&names),
            0x005e_728f_31eb_739d,
            "wire struct NAMES or their DECLARATION ORDER changed. Reordering two struct \
             blocks does not move the wire - only field and variant order does - so \
             that case is a safe digest update, not a break. Live structs:\n{}",
            names.join("\n")
        );

        // (struct, field count, digest of the field names in declaration order)
        let pinned: &[(&str, usize, u64)] = &[
            ("WorkspaceInfo", 28, 0x58fe_feda_2f82_149d),
            ("WorkspaceMemberInfo", 5, 0x0c41_685b_8d16_1f96),
            ("WorkspaceMemberInput", 2, 0xf54d_b307_8d15_95b7),
            ("ProvisionStepInfo", 4, 0x68e3_5d46_c0ea_f287),
            ("SessionInfo", 11, 0x824b_2889_46d8_1e69),
            ("WorkspaceNodeInfo", 8, 0x67e7_c8c7_c4c1_a45f),
            ("FileEntryInfo", 4, 0x3ccf_07ec_9800_df5f),
            ("GrepHitInfo", 4, 0x1650_e8d7_e4e5_d9f2),
            ("GitStatusEntry", 4, 0x49e5_76c6_7324_6b20),
            ("GitCommitInfo", 5, 0x019c_2c36_3903_dac9),
            ("GitBranchInfo", 6, 0xb06f_33d4_71fe_353d),
            ("DiffHunkInfo", 3, 0xe7f2_40f4_e97d_7cbb),
            ("WorktreeInfo", 10, 0x11d7_5750_8cbd_512c),
            ("PatchSetInfo", 11, 0x799d_9e69_1b52_767a),
            ("PatchHunkInfo", 5, 0xd686_1493_db13_359a),
            ("PatchFileInfo", 10, 0x96be_ebf7_5de2_e1a0),
            ("PatchHunkDecision", 2, 0x2767_1fcb_795c_996d),
            ("PatchFileDecision", 4, 0x15bf_36bc_d81c_98e8),
            ("TimelineEventInfo", 8, 0xc583_d9de_648e_8c65),
            ("OperationInfo", 12, 0x6921_0764_102a_67ac),
            ("ApprovalInfo", 15, 0xd781_163a_0619_a549),
            ("AskAccountInfo", 6, 0xaad2_25bf_7171_2466),
            ("GrantInfo", 5, 0x1a7f_f555_54db_8b6a),
            ("AllowlistEntryInfo", 5, 0xc64d_a277_ad31_dd0f),
            ("TaskInfo", 5, 0xd6b6_43d9_787f_b53c),
            ("RunInfo", 16, 0x5b40_4a4b_71dc_7bdb),
            ("RunAccountInfo", 4, 0xc21b_f4c3_d295_80e3),
            ("TerminalCellRow", 3, 0xf95e_9a96_0477_8adc),
            ("IndexStateInfo", 6, 0xf9f3_c916_3f7d_79f3),
            ("CodeSearchHit", 7, 0x0997_eab9_7cfa_8437),
            ("TerminalCursorInfo", 3, 0xd245_da5e_b4b2_8b6a),
            ("TerminalInfo", 8, 0x88df_230c_eda6_6c6a),
            ("MergeStepInfo", 3, 0x26f0_3369_dff9_d959),
            ("WorkspaceUserCandidate", 3, 0x36ee_e757_d9b8_5892),
            ("ProjectLinkInfo", 4, 0x26dd_9e9b_d518_ac33),
            ("RepoEntryInfo", 3, 0x1b40_a301_64bc_d837),
        ];
        assert_eq!(pinned.len(), structs.len());
        for (name, count, digest) in pinned {
            let item = structs
                .iter()
                .find(|item| &item.name == name)
                .unwrap_or_else(|| panic!("struct '{name}' is gone from the wire module"));
            let fields = &item.entries();
            assert_eq!(
                item.members.len(),
                *count,
                "'{name}' field COUNT changed. Adding a field with #[serde(default)] is the \
                 supported move - update the count and digest here. Live fields:\n{}",
                fields.join("\n")
            );
            assert_eq!(
                name_digest(fields),
                *digest,
                "'{name}' field NAMES or their order changed. The dashboard decodes these by \
                 name, and a round-trip test cannot see the break because it re-encodes with the \
                 new name. Live fields:\n{}",
                fields.join("\n")
            );
        }
    }

    /// Golden wire snapshot: ciborium encodes enum variants as a 1-element map
    /// keyed by the variant NAME (external tagging). Pinning exact bytes turns
    /// any accidental rename of a variant, field or the
    /// `MessageBody::CodeStudioBody` tag into a test failure.
    #[test]
    fn code_studio_wire_golden() {
        let list = CodeStudioPayload::WorkspacesListRequest {
            include_archived: false,
        };
        let bytes = crate::cbor::encode(&list).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes(
                "a175576f726b7370616365734c69737452657175657374a170696e636c7564655f6172636869766564f4"
            ),
            "WorkspacesListRequest wire drift"
        );

        let body = MessageBody::CodeStudioBody(list);
        let bytes = crate::cbor::encode(&body).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes(
                "a16e436f646553747564696f426f6479a175576f726b7370616365734c69737452657175657374a170696e636c7564655f6172636869766564f4"
            ),
            "MessageBody::CodeStudioBody wire drift"
        );

        let close = CodeStudioPayload::SessionCloseRequest {
            workspace_id: "w1".to_string(),
            session_id: "s1".to_string(),
        };
        let bytes = crate::cbor::encode(&close).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes(
                "a17353657373696f6e436c6f736552657175657374a26c776f726b73706163655f69646277316a73657373696f6e5f6964627331"
            ),
            "SessionCloseRequest wire drift"
        );

        let abandon = CodeStudioPayload::PatchSetAbandonRequest {
            workspace_id: "w1".to_string(),
            session_id: "s1".to_string(),
            patch_set_id: "p1".to_string(),
        };
        let bytes = crate::cbor::encode(&abandon).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes(
                "a17650617463685365744162616e646f6e52657175657374a36c776f726b73706163655f69646277316a73657373696f6e5f69646273316c70617463685f7365745f6964627031"
            ),
            "PatchSetAbandonRequest wire drift"
        );

        let decide = CodeStudioPayload::ApprovalDecideRequest {
            workspace_id: "w1".to_string(),
            session_id: "s1".to_string(),
            approval_id: "a1".to_string(),
            decision: "deny".to_string(),
        };
        let bytes = crate::cbor::encode(&decide).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes(
                "a175417070726f76616c44656369646552657175657374a46c776f726b73706163655f69646277316a73657373696f6e5f69646273316b617070726f76616c5f6964626131686465636973696f6e6464656e79"
            ),
            "ApprovalDecideRequest wire drift"
        );

        let index = CodeStudioPayload::IndexStatusRequest {
            workspace_id: "w1".to_string(),
        };
        let bytes = crate::cbor::encode(&index).expect("encode");
        assert_eq!(
            bytes,
            hex_bytes("a172496e64657853746174757352657175657374a16c776f726b73706163655f6964627731"),
            "IndexStatusRequest wire drift"
        );
    }

    #[test]
    fn the_wire_has_no_place_to_put_secret_material_in_a_response() {
        // The create request carries material once; nothing sent BACK may.
        let json = serde_json::to_string(&CodeStudioPayload::WorkspaceGetResponse {
            workspace: WorkspaceInfo {
                workspace_id: "w1".into(),
                name: "Core".into(),
                slug: "core".into(),
                node_id: "n1".into(),
                node_name: "dev".into(),
                is_local: true,
                exec_mode: "trusted_native".into(),
                egress_enforcement: "unrestricted".into(),
                repo_kind: "git".into(),
                repo_url: None,
                repo_auth_kind: Some("token".into()),
                has_secret: true,
                default_branch: None,
                target_branch: None,
                autonomy_ceiling: "normal".into(),
                egress_policy: "org_approved".into(),
                index_enabled: false,
                status: "active".into(),
                status_detail: None,
                my_role: "owner".into(),
                member_count: 1,
                open_sessions: 0,
                disk_used_bytes: 0,
                quota_disk_bytes: None,
                created_at: String::new(),
                updated_at: String::new(),
                quota_sessions: None,
                sessions_waiting: 0,
            },
            members: Vec::new(),
            provisioning: Vec::new(),
        })
        .expect("json");
        assert!(!json.contains("secret_material"));
        assert!(!json.contains("secret_ref"));
    }
}
